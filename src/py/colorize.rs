//! What `CPython`'s own library uses of `_colorize`: whether its messages are in color, and the
//! colors of `argparse`.

use super::builtins::take_kw;
use super::interp::{Interp, R, unsupported};
use super::modules::{exact_args, no_kw_args};
use super::objects::Obj;
use super::value::{StrKey, Value};
use std::rc::Rc;

/// The default theme's section for `argparse`.
const ARGPARSE: &[(&str, &str)] = &[
    ("usage", "\x1b[1;34m"),
    ("prog", "\x1b[1;35m"),
    ("prog_extra", "\x1b[35m"),
    ("heading", "\x1b[1;34m"),
    ("summary_long_option", "\x1b[36m"),
    ("summary_short_option", "\x1b[32m"),
    ("summary_label", "\x1b[33m"),
    ("summary_action", "\x1b[32m"),
    ("long_option", "\x1b[1;36m"),
    ("short_option", "\x1b[1;32m"),
    ("label", "\x1b[1;33m"),
    ("action", "\x1b[1;32m"),
    ("default", "\x1b[90m"),
    ("interpolated_value", "\x1b[33m"),
    ("reset", "\x1b[0m"),
    ("error", "\x1b[1;35m"),
    ("warning", "\x1b[1;33m"),
    ("message", "\x1b[35m"),
];

fn namespace(fields: Vec<(&str, Value)>) -> Value {
    Value::Obj(Rc::new(Obj::Namespace(
        fields.into_iter().map(|(name, value)| (name.into(), value)).collect::<Vec<_>>().into(),
    )))
}

pub fn function(interp: &Interp, name: &str, args: &[Value], mut kw: Vec<(super::shared::Text, Value)>) -> R<Value> {
    match name {
        "can_colorize" => {
            let file = take_kw(&mut kw, "file").unwrap_or(Value::None);
            no_kw_args(&kw, args, name)?;
            can_colorize(interp, &file).map(Value::Bool)
        }
        "get_theme" => {
            // Others have more colors.
            let force = take_kw(&mut kw, "force_color").is_some_and(|force| force.truthy());
            no_kw_args(&kw, args, name)?;
            if !force || !interp.imports.in_library(interp.line()) {
                return unsupported("_colorize.get_theme");
            }
            let colors = ARGPARSE.iter().map(|(name, color)| (*name, Value::str(color))).collect();
            Ok(namespace(vec![("argparse", namespace(colors))]))
        }
        "decolor" => {
            let [Value::Str(text)] = exact_args(args, name)? else { return unsupported("_colorize.decolor") };
            Ok(Value::string(decolor(text)))
        }
        _ => unsupported(format!("_colorize.{name}")),
    }
}

fn can_colorize(interp: &Interp, file: &Value) -> R<bool> {
    let Value::Dict(environ) = interp.environ() else { return unsupported("os.environ") };
    let environ = environ.borrow();
    let is = |name: &str, test: &dyn Fn(&str) -> bool| matches!(environ.map.get(&StrKey(name)), Some(Value::Str(value)) if test(value));
    if is("PYTHON_COLORS", &|_| true) {
        return unsupported("PYTHON_COLORS");
    }
    if is("NO_COLOR", &|value| !value.is_empty()) {
        return Ok(false);
    }
    if is("FORCE_COLOR", &|value| !value.is_empty()) {
        return Ok(true);
    }
    if is("TERM", &|value| value == "dumb") {
        return Ok(false);
    }
    let descriptor = match file {
        Value::None => 1,
        Value::Obj(object) => match &**object {
            Obj::Stream(descriptor) => i32::from(*descriptor),
            Obj::File(_) => return Ok(false),
            _ => return unsupported("_colorize.can_colorize of this file"),
        },
        _ => return unsupported("_colorize.can_colorize of this file"),
    };
    // SAFETY: isatty(3) takes a plain integer.
    Ok(unsafe { libc::isatty(descriptor) } == 1)
}

/// The text without the colors `_colorize` knows: those above, the others it has for the same
/// parameters, and the bright ones.
fn decolor(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("\x1b[") {
        out.push_str(before);
        match after.split_once('m') {
            Some((code, after)) if is_color(code) => rest = after,
            _ => {
                out.push_str("\x1b[");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn is_color(code: &str) -> bool {
    if !code.bytes().all(|byte| byte.is_ascii_digit() || byte == b';') {
        return false;
    }
    let code = code.strip_prefix("1;").filter(|color| matches!(color.parse(), Ok(30..=37))).unwrap_or(code);
    !code.starts_with('0') && matches!(code.parse(), Ok(1 | 30..=37 | 40..=47 | 90..=97 | 100..=107)) || code == "0"
}
