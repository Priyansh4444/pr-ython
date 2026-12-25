//! `pprint`: values on as many lines as they need.

use super::builtins::{Kw, arity, char_len, no_kw, py_isspace, take_kw};
use super::interp::{Interp, R, unsupported};
use super::strings::visit_lines;
use super::value::{DictKind, Value, repr_separator};

/// Values inside each other. More may be a value that contains itself.
const DEPTH: usize = 100;

struct Printer {
    indent: usize,
    width: usize,
    depth: usize,
    compact: bool,
    sorts: bool,
    out: String,
}

/// A value that is shown on several lines, with what is around its items.
struct Parts {
    open: &'static str,
    close: &'static str,
    items: Vec<Value>,
}

pub fn function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    if name == "saferepr" {
        arity(&args, 1, 1, name)?;
        no_kw(&kw, name)?;
        let printer =
            Printer { indent: 1, width: 80, depth: usize::MAX, compact: false, sorts: true, out: String::new() };
        let shown = args.first().map_or_else(|| Ok(String::new()), |value| printer.repr(interp, value, 0))?;
        return Ok(Value::string(shown));
    }
    let mut args = args.into_iter();
    let Some(object) = args.next().or_else(|| take_kw(&mut kw, "object")) else {
        return unsupported(format!("{name}() without a value"));
    };
    let stream = if name == "pformat" { None } else { args.next().or_else(|| take_kw(&mut kw, "stream")) };
    let mut number = |name: &str, default: usize| match args.next().or_else(|| take_kw(&mut kw, name)) {
        None => Ok(default),
        Some(Value::None) if name == "depth" => Ok(default),
        Some(Value::Int(number))
            if let Ok(number) = usize::try_from(number)
                && (number > 0 || name == "indent") =>
        {
            Ok(number)
        }
        Some(_) => unsupported(format!("the {name} of pprint")),
    };
    let (indent, width, depth) = (number("indent", 1)?, number("width", 80)?, number("depth", usize::MAX)?);
    let mut flag = |name: &str, default: bool| take_kw(&mut kw, name).map_or(default, |value| value.truthy());
    let (compact, sorts) = (flag("compact", false), flag("sort_dicts", name != "pp"));
    no_kw(&kw, name)?;
    let mut printer = Printer { indent, width, depth, compact, sorts, out: String::new() };
    printer.show(interp, &object, 0, 0, 0)?;
    if name == "pformat" {
        return Ok(Value::string(printer.out));
    }
    printer.out.push('\n');
    super::builtins::write_to(interp, stream.as_ref(), &printer.out)?;
    Ok(Value::None)
}

impl Printer {
    /// The value on one line, as an item of `level` others.
    fn repr(&self, interp: &mut Interp, value: &Value, level: usize) -> R<String> {
        let parts = match value {
            Value::Dict(dict) if matches!(dict.borrow().kind, DictKind::Plain) => None,
            Value::List(items) => Some(Parts { open: "[", close: "]", items: items.borrow().to_vec() }),
            Value::Tuple(items) if items.labels().is_none() => {
                let close = if items.len() == 1 { ",)" } else { ")" };
                Some(Parts { open: "(", close, items: items.to_vec() })
            }
            _ => return interp.repr(value),
        };
        if level > DEPTH {
            return unsupported("a deep value for pprint");
        }
        let hidden = level >= self.depth;
        let inside = level.saturating_add(1);
        let mut out = String::new();
        let Some(Parts { open, close, items }) = parts else {
            let entries = self.entries(interp, value)?;
            if hidden && !entries.is_empty() {
                return Ok("{...}".into());
            }
            out.push('{');
            for (index, (key, value)) in entries.iter().enumerate() {
                repr_separator(index, &mut out);
                out.push_str(&self.repr(interp, key, inside)?);
                out.push_str(": ");
                out.push_str(&self.repr(interp, value, inside)?);
            }
            out.push('}');
            return Ok(out);
        };
        out.push_str(open);
        if hidden && !items.is_empty() {
            out.push_str("...");
        } else {
            for (index, item) in items.iter().enumerate() {
                repr_separator(index, &mut out);
                out.push_str(&self.repr(interp, item, inside)?);
            }
        }
        out.push_str(close);
        Ok(out)
    }

    /// Writes a value after `indent` columns, with `allowance` for what follows it.
    fn show(&mut self, interp: &mut Interp, value: &Value, indent: usize, allowance: usize, level: usize) -> R<()> {
        let shown = self.repr(interp, value, level)?;
        let room = self.width.checked_sub(indent.saturating_add(allowance));
        if room.is_some_and(|room| char_len(&shown) <= room) {
            self.out.push_str(&shown);
            return Ok(());
        }
        let level = level.saturating_add(1);
        let parts = match value {
            Value::Dict(dict) if matches!(dict.borrow().kind, DictKind::Plain) => {
                return self.show_dict(interp, value, indent, allowance.saturating_add(1), level);
            }
            Value::List(items) => Parts { open: "[", close: "]", items: items.borrow().to_vec() },
            Value::Tuple(items) if items.labels().is_none() => {
                Parts { open: "(", close: if items.len() == 1 { ",)" } else { ")" }, items: items.to_vec() }
            }
            Value::Set(items) if !items.borrow().is_empty() => {
                let items = items.borrow().iter().map(|key| key.0.clone()).collect();
                Parts { open: "{", close: "}", items: sorted(interp, items)? }
            }
            Value::FrozenSet(items) if !items.is_empty() => {
                let items = items.iter().map(|key| key.0.clone()).collect();
                Parts { open: "frozenset({", close: "})", items: sorted(interp, items)? }
            }
            Value::Str(text) if !text.is_empty() => {
                self.show_text(text, &shown, indent, allowance, level);
                return Ok(());
            }
            Value::Bytes(bytes) => {
                self.show_bytes(bytes, &shown, indent, allowance, level);
                return Ok(());
            }
            Value::Obj(_) | Value::Dict(_) => return unsupported("a wide value of this type for pprint"),
            Value::Instance(inst) if inst.class.dataclass_info().is_some() => {
                return unsupported("a wide dataclass for pprint");
            }
            _ => {
                self.out.push_str(&shown);
                return Ok(());
            }
        };
        self.out.push_str(parts.open);
        let indent = if parts.open == "frozenset({" { indent.saturating_add(10) } else { indent };
        self.show_items(interp, &parts.items, indent, allowance.saturating_add(parts.close.len()), level)?;
        self.out.push_str(parts.close);
        Ok(())
    }

    fn break_line(&mut self, indent: usize) {
        self.out.push('\n');
        self.pad(indent);
    }

    fn pad(&mut self, count: usize) {
        self.out.extend(std::iter::repeat_n(' ', count));
    }

    fn entries(&self, interp: &mut Interp, dict: &Value) -> R<Vec<(Value, Value)>> {
        let Value::Dict(dict) = dict else { return Ok(Vec::new()) };
        let entries: Vec<(Value, Value)> =
            dict.borrow().map.iter().map(|(key, value)| (key.0.clone(), value.clone())).collect();
        if !self.sorts {
            return Ok(entries);
        }
        check_order(entries.iter().map(|(key, _)| key))?;
        super::sort::sort_pairs(interp, entries, false)
    }

    fn show_dict(&mut self, interp: &mut Interp, dict: &Value, indent: usize, allowance: usize, level: usize) -> R<()> {
        self.out.push('{');
        self.pad(self.indent.saturating_sub(1));
        let indent = indent.saturating_add(self.indent);
        let entries = self.entries(interp, dict)?;
        for (index, (key, value)) in entries.iter().enumerate() {
            if index > 0 {
                self.out.push(',');
                self.break_line(indent);
            }
            let key = self.repr(interp, key, level)?;
            self.out.push_str(&key);
            self.out.push_str(": ");
            let last = index.saturating_add(1) == entries.len();
            let column = indent.saturating_add(char_len(&key)).saturating_add(2);
            self.show(interp, value, column, if last { allowance } else { 1 }, level)?;
        }
        self.out.push('}');
        Ok(())
    }

    fn show_items(
        &mut self,
        interp: &mut Interp,
        items: &[Value],
        indent: usize,
        allowance: usize,
        level: usize,
    ) -> R<()> {
        let indent = indent.saturating_add(self.indent);
        self.pad(self.indent.saturating_sub(1));
        let mut whole = self.width.saturating_add(1).saturating_sub(indent);
        let mut left = whole;
        let mut same_line = false;
        for (index, item) in items.iter().enumerate() {
            let last = index.saturating_add(1) == items.len();
            if last {
                whole = whole.saturating_sub(allowance);
                left = left.saturating_sub(allowance);
            }
            if self.compact {
                let shown = self.repr(interp, item, level)?;
                let width = char_len(&shown).saturating_add(2);
                if left < width {
                    left = whole;
                    same_line = false;
                }
                if left >= width {
                    left = left.saturating_sub(width);
                    if index > 0 && same_line {
                        self.out.push_str(", ");
                    } else if index > 0 {
                        self.out.push(',');
                        self.break_line(indent);
                    }
                    same_line = true;
                    self.out.push_str(&shown);
                    continue;
                }
            }
            if index > 0 {
                self.out.push(',');
                self.break_line(indent);
            }
            same_line = false;
            self.show(interp, item, indent, if last { allowance } else { 1 }, level)?;
        }
        Ok(())
    }

    /// Writes bytes as several literals, which break after every fourth byte at most.
    fn show_bytes(&mut self, bytes: &[u8], shown: &str, indent: usize, allowance: usize, level: usize) {
        if bytes.len() <= 4 {
            self.out.push_str(shown);
            return;
        }
        let outermost = level == 1;
        let extra = usize::from(outermost);
        let (indent, allowance) = (indent.saturating_add(extra), allowance.saturating_add(extra));
        let width = self.width.saturating_sub(indent);
        self.out.push_str(if outermost { "(" } else { "" });
        let (mut start, mut end) = (0, 0);
        while end < bytes.len() {
            let next = end.saturating_add(4).min(bytes.len());
            let candidate = Value::bytes(bytes.get(start..next).unwrap_or_default().to_vec()).repr_string();
            // `CPython` allows for what follows only after a part with fewer bytes.
            let last = next < end.saturating_add(4);
            if candidate.len() > if last { width.saturating_sub(allowance) } else { width } && start < end {
                self.push_bytes(bytes.get(start..end));
                self.break_line(indent);
                start = end;
            }
            end = next;
        }
        self.push_bytes(bytes.get(start..end));
        self.out.push_str(if outermost { ")" } else { "" });
    }

    fn push_bytes(&mut self, bytes: Option<&[u8]>) {
        super::value::bytes_repr(bytes.unwrap_or_default(), &mut self.out);
    }

    /// Writes a string as several literals, which break after spaces.
    fn show_text(&mut self, text: &str, shown: &str, indent: usize, allowance: usize, level: usize) {
        let outermost = level == 1;
        let extra = usize::from(outermost);
        let (indent, allowance) = (indent.saturating_add(extra), allowance.saturating_add(extra));
        let width = self.width.saturating_sub(indent);
        let mut lines: Vec<String> = Vec::new();
        visit_lines(text, true, |line| lines.push(line.to_owned()));
        let mut chunks = Vec::new();
        for (index, line) in lines.iter().enumerate() {
            let last = index.saturating_add(1) == lines.len();
            let line_repr = Value::str(line).repr_string();
            if char_len(&line_repr) <= if last { width.saturating_sub(allowance) } else { width } {
                chunks.push(line_repr);
                continue;
            }
            let (mut current, mut rest) = ("", &**line);
            while !rest.is_empty() {
                let word = rest.find(py_isspace).unwrap_or(rest.len());
                let after = rest.get(word..).unwrap_or_default();
                let end = after.find(|c| !py_isspace(c)).map_or(rest.len(), |space| word.saturating_add(space));
                let start = line.len().saturating_sub(rest.len()).saturating_sub(current.len());
                let (part, following) = rest.split_at_checked(end).unwrap_or((rest, ""));
                let candidate =
                    line.get(start..start.saturating_add(current.len()).saturating_add(end)).unwrap_or(part);
                let room = if following.is_empty() && last { width.saturating_sub(allowance) } else { width };
                if char_len(&Value::str(candidate).repr_string()) > room {
                    if !current.is_empty() {
                        chunks.push(Value::str(current).repr_string());
                    }
                    current = part;
                } else {
                    current = candidate;
                }
                rest = following;
            }
            if !current.is_empty() {
                chunks.push(Value::str(current).repr_string());
            }
        }
        if chunks.len() == 1 {
            self.out.push_str(shown);
            return;
        }
        self.out.push_str(if outermost { "(" } else { "" });
        for (index, chunk) in chunks.iter().enumerate() {
            if index > 0 {
                self.break_line(indent);
            }
            self.out.push_str(chunk);
        }
        self.out.push_str(if outermost { ")" } else { "" });
    }
}

/// Fails if some of the values cannot be compared, which sorts them by their addresses.
fn check_order<'a>(values: impl Iterator<Item = &'a Value>) -> R<()> {
    let kind = |value: &Value| match value {
        Value::Str(_) => 1,
        Value::Int(_) | Value::Bool(_) | Value::Float(_) | Value::BigInt(_) => 2,
        _ => 0,
    };
    let mut kinds: Vec<i32> = values.map(kind).collect();
    let count = kinds.len();
    kinds.dedup();
    if count < 2 || matches!(kinds.as_slice(), [1 | 2]) { Ok(()) } else { unsupported("the order of keys for pprint") }
}

fn sorted(interp: &mut Interp, items: Vec<Value>) -> R<Vec<Value>> {
    check_order(items.iter())?;
    let pairs = items.into_iter().map(|item| (item, Value::None)).collect();
    Ok(super::sort::sort_pairs(interp, pairs, false)?.into_iter().map(|(item, _)| item).collect())
}
