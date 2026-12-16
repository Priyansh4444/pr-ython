//! `bisect`, following `Modules/_bisectmodule.c`.

use super::builtins::{Kw, expect_int, length, no_kw, take_kw};
use super::interp::{Interp, R, unsupported};
use super::modules::positional_or_keyword;
use super::value::{ExcKind, Value};

pub fn function(interp: &mut Interp, name: &str, args: &[Value], mut kw: Kw) -> R<Value> {
    let mut given = |index, name| positional_or_keyword(args, index, &mut kw, name);
    let (items, item) = (given(0, "a"), given(1, "x"));
    let (lo, hi) = (given(2, "lo"), given(3, "hi"));
    let key = take_kw(&mut kw, "key").filter(|key| !matches!(key, Value::None));
    no_kw(&kw, name)?;
    let (Some(items), Some(item), 0..=4) = (items, item, args.len()) else {
        return unsupported("bisect with these arguments");
    };
    let insert = name.starts_with("insort");
    if !matches!((&items, insert), (Value::List(_), _) | (Value::Tuple(_) | Value::Range(_), false)) {
        return unsupported("bisect on this sequence");
    }
    let lo = lo.map_or(Ok(0), |lo| expect_int(&lo, "lo"))?;
    let Ok(mut lo) = usize::try_from(lo) else {
        return unsupported("bisect with a negative start");
    };
    let len = length(interp, &items)?;
    let mut hi = match hi.filter(|hi| !matches!(hi, Value::None)) {
        None => len,
        Some(hi) => match usize::try_from(expect_int(&hi, "hi")?) {
            Ok(hi) if hi <= len => hi,
            _ => return unsupported("bisect with an end outside the sequence"),
        },
    };
    let keyed = |interp: &mut Interp, value: Value| match &key {
        Some(key) => interp.call(key.clone(), vec![value], Vec::new()),
        None => Ok(value),
    };
    let wanted = if insert { keyed(interp, item.clone())? } else { item.clone() };
    let left = name.ends_with("_left");
    while lo < hi {
        let middle = lo.midpoint(hi);
        let Ok(index) = i64::try_from(middle) else { return unsupported("bisect on a huge range") };
        let found = interp.get_item(&items, &Value::Int(index))?;
        let found = keyed(interp, found)?;
        let before = if left { interp.less(&found, &wanted)? } else { !interp.less(&wanted, &found)? };
        if before { lo = middle.saturating_add(1) } else { hi = middle }
    }
    if let (Value::List(list), true) = (&items, insert) {
        let mut list = list.borrow_mut();
        let end = list.len();
        list.insert(lo.min(end), item);
        return Ok(Value::None);
    }
    i64::try_from(lo).map(Value::Int).map_err(|_| Interp::exc(ExcKind::OverflowError, "index too large"))
}
