//! Type feedback for finding the shapes programs use most (build with `--features feedback`,
//! run with `PR_YTHON_FEEDBACK=path`). Each run appends one JSON object of event counts.

use super::value::Value;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write;

thread_local! {
    static COUNTS: RefCell<HashMap<String, u64>> = RefCell::new(HashMap::new());
}

pub fn record(event: std::fmt::Arguments<'_>) {
    COUNTS.with_borrow_mut(|counts| {
        let slot = counts.entry(event.to_string()).or_insert(0);
        *slot = slot.saturating_add(1);
    });
}

/// The type of `value` with a size class: ints by the narrowest machine type holding them,
/// strs by ASCII-ness and length.
pub fn shape(value: &Value) -> String {
    match value {
        Value::Int(n) if (0..=255).contains(n) => "int:u8".into(),
        Value::Int(n) if i32::try_from(*n).is_ok() => "int:i32".into(),
        Value::Int(_) => "int:i64".into(),
        Value::Str(s) => {
            let size = match s.len() {
                0 => "0",
                1 => "1",
                2..=16 => "16",
                17..=256 => "256",
                257..=65536 => "64k",
                _ => "big",
            };
            format!("str:{}:{size}", if s.is_ascii() { "ascii" } else { "utf8" })
        }
        Value::List(items) => format!("list:{}", homogeneous(&items.borrow())),
        Value::Tuple(items) => format!("tuple:{}", homogeneous(items)),
        other => other.type_name().into(),
    }
}

fn homogeneous(items: &[Value]) -> &'static str {
    match items.first() {
        None => "empty",
        Some(first) if items.iter().all(|v| std::mem::discriminant(v) == std::mem::discriminant(first)) => {
            first.type_name()
        }
        Some(_) => "mixed",
    }
}

pub fn dump() {
    let Some(path) = std::env::var_os("PR_YTHON_FEEDBACK") else { return };
    COUNTS.with_borrow(|counts| {
        let mut line = String::from("{");
        for (index, (key, count)) in counts.iter().enumerate() {
            if index > 0 {
                line.push(',');
            }
            let _ = write!(line, "{key:?}:{count}");
        }
        line.push_str("}\n");
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = std::io::Write::write_all(&mut file, line.as_bytes());
        }
    });
}
