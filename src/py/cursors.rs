//! Where loops over sets are, and those that go backwards over something else than a list. Each
//! works its items out as it goes, so that a loop that breaks pays for what it used.

use super::interp::{Ex, Interp, Iter, R, unsupported};
use super::objects::ViewKind;
use super::shared::{Shared, Text};
use super::value::{Dict, ExcKind, KeySet, Seen, Value, range_len, range_value, set_is_ordered};
use std::cell::RefCell;
use std::rc::Rc;

/// Where a loop over a set is in its table.
pub struct SetCursor {
    set: Value,
    slot: usize,
    len: usize,
    /// Whether the program can tell in which order the members come.
    ordered: bool,
}

impl SetCursor {
    pub fn new(set: &Value, ordered: bool) -> R<Self> {
        if ordered && with_set(set, set_is_ordered) == Some(false) {
            return unsupported("set iteration order");
        }
        let len = with_set(set, KeySet::len).unwrap_or_default();
        Ok(Self { set: set.clone(), slot: 0, len, ordered })
    }

    pub fn next(&mut self) -> R<Option<Value>> {
        let step = |set: &KeySet| {
            if set.len() != self.len {
                return Err(Interp::exc(ExcKind::RuntimeError, "Set changed size during iteration"));
            }
            if self.ordered && !set_is_ordered(set) {
                return unsupported("set iteration order");
            }
            Ok(set.next_from(self.slot).map(|(next, key)| (next, key.0.clone())))
        };
        let found = with_set(&self.set, step).transpose();
        if found.is_err() {
            // It fails from now on, whatever happens to the set.
            self.len = usize::MAX;
        }
        Ok(found?.flatten().map(|(next, item)| {
            self.slot = next;
            item
        }))
    }

    pub const fn remaining(&self) -> usize {
        self.len
    }
}

fn with_set<T>(set: &Value, read: impl FnOnce(&KeySet) -> T) -> Option<T> {
    match set {
        Value::Set(set) => Some(read(&set.borrow())),
        Value::FrozenSet(set) => Some(read(set)),
        _ => None,
    }
}

/// The answer of an iterator over a dict that is no longer as it was `seen`. With other entries
/// in place of removed ones, `CPython` goes on where its table happens to have them.
pub fn dict_changed<T: Default>(dict: &Dict, seen: &mut Seen) -> R<T> {
    let ordered = dict.kind.is_ordered();
    if ordered && *seen == Seen::NEVER {
        return Ok(T::default());
    }
    if !ordered && dict.map.len() == seen.len {
        return unsupported("dictionary keys changed during iteration");
    }
    *seen = Seen::NEVER;
    let what = if ordered { "OrderedDict mutated" } else { "dictionary changed size" };
    Err(Interp::exc(ExcKind::RuntimeError, format!("{what} during iteration")))
}

/// A loop that goes backwards, and the position it has come to.
pub enum Backwards {
    Tuple(Shared<Value>, usize),
    Str(Text, usize),
    Bytes(Shared<u8>, usize),
    Dict(Rc<RefCell<Dict>>, usize, Seen, ViewKind),
}

impl Backwards {
    /// Over a dict or a view of one.
    pub fn dict(dict: &Rc<RefCell<Dict>>, kind: ViewKind) -> Self {
        Self::Dict(dict.clone(), usize::MAX, dict.borrow().map.seen(), kind)
    }

    pub fn next(&mut self) -> R<Option<Value>> {
        Ok(match self {
            Self::Tuple(items, end) => previous(items, end).cloned(),
            Self::Bytes(bytes, end) => previous(bytes, end).map(|&byte| Value::Int(i64::from(byte))),
            Self::Str(text, end) => {
                let last = text.get(..*end).and_then(|text| text.chars().next_back());
                last.and_then(|last| {
                    let start = end.saturating_sub(last.len_utf8());
                    text.get(start..std::mem::replace(end, start)).map(Value::str)
                })
            }
            Self::Dict(dict, end, seen, kind) => {
                let dict = dict.borrow();
                if dict.map.seen() != *seen {
                    return dict_changed(&dict, seen);
                }
                dict.map.next_back_from(*end).map(|(at, key, value)| {
                    *end = at;
                    match kind {
                        ViewKind::Keys => key.0.clone(),
                        ViewKind::Values => value.clone(),
                        ViewKind::Items => Value::pair(key.0.clone(), value.clone()),
                    }
                })
            }
        })
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Tuple(..) | Self::Str(..) | Self::Bytes(..) => "reversed",
            Self::Dict(dict, ..) if dict.borrow().kind.is_ordered() => "odict_iterator",
            Self::Dict(.., ViewKind::Keys) => "dict_reversekeyiterator",
            Self::Dict(.., ViewKind::Values) => "dict_reversevalueiterator",
            Self::Dict(.., ViewKind::Items) => "dict_reverseitemiterator",
        }
    }

    pub const fn remaining(&self) -> usize {
        match self {
            Self::Tuple(_, end) | Self::Str(_, end) | Self::Bytes(_, end) => *end,
            Self::Dict(_, _, seen, _) => seen.len,
        }
    }
}

fn previous<'a, T>(items: &'a [T], end: &mut usize) -> Option<&'a T> {
    *end = end.checked_sub(1)?;
    items.get(*end)
}

/// A loop over the integers of a range from the last to the first.
pub fn range_backwards((start, end, step): (i64, i64, i64)) -> R<Iter> {
    let count = range_len(start, end, step);
    if count == 0 {
        return Ok(Iter::Range(0, 0, 1));
    }
    let last = i64::try_from(range_value(start, step, count.saturating_sub(1)));
    let (Ok(last), Some(end), Some(step)) = (last, start.checked_sub(step), step.checked_neg()) else {
        return Err(Ex::Unsupported("reversed() of a range at the end of the 64-bit integers".into()));
    };
    Ok(Iter::Range(last, end, step))
}
