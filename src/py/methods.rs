//! The attributes of the built-in types, as `dir()` lists them in `CPython`, so that a call of a
//! method that one lacks raises before its arguments are evaluated, as it does in `CPython`.

use super::attrs::AttrName;
use super::value::{DictKind, Value};
use std::mem::discriminant;

#[rustfmt::skip]
const INT: [&str; 74] = [
    "__abs__", "__add__", "__and__", "__bool__", "__ceil__", "__class__", "__delattr__", "__dir__",
    "__divmod__", "__doc__", "__eq__", "__float__", "__floor__", "__floordiv__", "__format__", "__ge__",
    "__getattribute__", "__getnewargs__", "__getstate__", "__gt__", "__hash__", "__index__", "__init__",
    "__init_subclass__", "__int__", "__invert__", "__le__", "__lshift__", "__lt__", "__mod__", "__mul__",
    "__ne__", "__neg__", "__new__", "__or__", "__pos__", "__pow__", "__radd__", "__rand__", "__rdivmod__",
    "__reduce__", "__reduce_ex__", "__repr__", "__rfloordiv__", "__rlshift__", "__rmod__", "__rmul__",
    "__ror__", "__round__", "__rpow__", "__rrshift__", "__rshift__", "__rsub__", "__rtruediv__", "__rxor__",
    "__setattr__", "__sizeof__", "__str__", "__sub__", "__subclasshook__", "__truediv__", "__trunc__",
    "__xor__", "as_integer_ratio", "bit_count", "bit_length", "conjugate", "denominator", "from_bytes", "imag",
    "is_integer", "numerator", "real", "to_bytes",
];

#[rustfmt::skip]
const FLOAT: [&str; 60] = [
    "__abs__", "__add__", "__bool__", "__ceil__", "__class__", "__delattr__", "__dir__", "__divmod__",
    "__doc__", "__eq__", "__float__", "__floor__", "__floordiv__", "__format__", "__ge__", "__getattribute__",
    "__getformat__", "__getnewargs__", "__getstate__", "__gt__", "__hash__", "__init__", "__init_subclass__",
    "__int__", "__le__", "__lt__", "__mod__", "__mul__", "__ne__", "__neg__", "__new__", "__pos__", "__pow__",
    "__radd__", "__rdivmod__", "__reduce__", "__reduce_ex__", "__repr__", "__rfloordiv__", "__rmod__",
    "__rmul__", "__round__", "__rpow__", "__rsub__", "__rtruediv__", "__setattr__", "__sizeof__", "__str__",
    "__sub__", "__subclasshook__", "__truediv__", "__trunc__", "as_integer_ratio", "conjugate", "from_number",
    "fromhex", "hex", "imag", "is_integer", "real",
];

#[rustfmt::skip]
const STR: [&str; 81] = [
    "__add__", "__class__", "__contains__", "__delattr__", "__dir__", "__doc__", "__eq__", "__format__",
    "__ge__", "__getattribute__", "__getitem__", "__getnewargs__", "__getstate__", "__gt__", "__hash__",
    "__init__", "__init_subclass__", "__iter__", "__le__", "__len__", "__lt__", "__mod__", "__mul__", "__ne__",
    "__new__", "__reduce__", "__reduce_ex__", "__repr__", "__rmod__", "__rmul__", "__setattr__", "__sizeof__",
    "__str__", "__subclasshook__", "capitalize", "casefold", "center", "count", "encode", "endswith",
    "expandtabs", "find", "format", "format_map", "index", "isalnum", "isalpha", "isascii", "isdecimal",
    "isdigit", "isidentifier", "islower", "isnumeric", "isprintable", "isspace", "istitle", "isupper", "join",
    "ljust", "lower", "lstrip", "maketrans", "partition", "removeprefix", "removesuffix", "replace", "rfind",
    "rindex", "rjust", "rpartition", "rsplit", "rstrip", "split", "splitlines", "startswith", "strip",
    "swapcase", "title", "translate", "upper", "zfill",
];

#[rustfmt::skip]
const LIST: [&str; 48] = [
    "__add__", "__class__", "__class_getitem__", "__contains__", "__delattr__", "__delitem__", "__dir__",
    "__doc__", "__eq__", "__format__", "__ge__", "__getattribute__", "__getitem__", "__getstate__", "__gt__",
    "__hash__", "__iadd__", "__imul__", "__init__", "__init_subclass__", "__iter__", "__le__", "__len__",
    "__lt__", "__mul__", "__ne__", "__new__", "__reduce__", "__reduce_ex__", "__repr__", "__reversed__",
    "__rmul__", "__setattr__", "__setitem__", "__sizeof__", "__str__", "__subclasshook__", "append", "clear",
    "copy", "count", "extend", "index", "insert", "pop", "remove", "reverse", "sort",
];

#[rustfmt::skip]
pub const TUPLE: [&str; 35] = [
    "__add__", "__class__", "__class_getitem__", "__contains__", "__delattr__", "__dir__", "__doc__", "__eq__",
    "__format__", "__ge__", "__getattribute__", "__getitem__", "__getnewargs__", "__getstate__", "__gt__",
    "__hash__", "__init__", "__init_subclass__", "__iter__", "__le__", "__len__", "__lt__", "__mul__", "__ne__",
    "__new__", "__reduce__", "__reduce_ex__", "__repr__", "__rmul__", "__setattr__", "__sizeof__", "__str__",
    "__subclasshook__", "count", "index",
];

#[rustfmt::skip]
pub const DICT: [&str; 46] = [
    "__class__", "__class_getitem__", "__contains__", "__delattr__", "__delitem__", "__dir__", "__doc__",
    "__eq__", "__format__", "__ge__", "__getattribute__", "__getitem__", "__getstate__", "__gt__", "__hash__",
    "__init__", "__init_subclass__", "__ior__", "__iter__", "__le__", "__len__", "__lt__", "__ne__", "__new__",
    "__or__", "__reduce__", "__reduce_ex__", "__repr__", "__reversed__", "__ror__", "__setattr__",
    "__setitem__", "__sizeof__", "__str__", "__subclasshook__", "clear", "copy", "fromkeys", "get", "items",
    "keys", "pop", "popitem", "setdefault", "update", "values",
];

#[rustfmt::skip]
const SET: [&str; 57] = [
    "__and__", "__class__", "__class_getitem__", "__contains__", "__delattr__", "__dir__", "__doc__", "__eq__",
    "__format__", "__ge__", "__getattribute__", "__getstate__", "__gt__", "__hash__", "__iand__", "__init__",
    "__init_subclass__", "__ior__", "__isub__", "__iter__", "__ixor__", "__le__", "__len__", "__lt__", "__ne__",
    "__new__", "__or__", "__rand__", "__reduce__", "__reduce_ex__", "__repr__", "__ror__", "__rsub__",
    "__rxor__", "__setattr__", "__sizeof__", "__str__", "__sub__", "__subclasshook__", "__xor__", "add",
    "clear", "copy", "difference", "difference_update", "discard", "intersection", "intersection_update",
    "isdisjoint", "issubset", "issuperset", "pop", "remove", "symmetric_difference",
    "symmetric_difference_update", "union", "update",
];

#[rustfmt::skip]
const FROZENSET: [&str; 44] = [
    "__and__", "__class__", "__class_getitem__", "__contains__", "__delattr__", "__dir__", "__doc__", "__eq__",
    "__format__", "__ge__", "__getattribute__", "__getstate__", "__gt__", "__hash__", "__init__",
    "__init_subclass__", "__iter__", "__le__", "__len__", "__lt__", "__ne__", "__new__", "__or__", "__rand__",
    "__reduce__", "__reduce_ex__", "__repr__", "__ror__", "__rsub__", "__rxor__", "__setattr__", "__sizeof__",
    "__str__", "__sub__", "__subclasshook__", "__xor__", "copy", "difference", "intersection", "isdisjoint",
    "issubset", "issuperset", "symmetric_difference", "union",
];

#[rustfmt::skip]
const BYTES: [&str; 78] = [
    "__add__", "__buffer__", "__bytes__", "__class__", "__contains__", "__delattr__", "__dir__", "__doc__",
    "__eq__", "__format__", "__ge__", "__getattribute__", "__getitem__", "__getnewargs__", "__getstate__",
    "__gt__", "__hash__", "__init__", "__init_subclass__", "__iter__", "__le__", "__len__", "__lt__", "__mod__",
    "__mul__", "__ne__", "__new__", "__reduce__", "__reduce_ex__", "__repr__", "__rmod__", "__rmul__",
    "__setattr__", "__sizeof__", "__str__", "__subclasshook__", "capitalize", "center", "count", "decode",
    "endswith", "expandtabs", "find", "fromhex", "hex", "index", "isalnum", "isalpha", "isascii", "isdigit",
    "islower", "isspace", "istitle", "isupper", "join", "ljust", "lower", "lstrip", "maketrans", "partition",
    "removeprefix", "removesuffix", "replace", "rfind", "rindex", "rjust", "rpartition", "rsplit", "rstrip",
    "split", "splitlines", "startswith", "strip", "swapcase", "title", "translate", "upper", "zfill",
];

/// Whether `receiver` is of a built-in type that has no attribute `name`.
pub fn lacks(receiver: &Value, name: &AttrName) -> bool {
    let kind = Some(discriminant(receiver));
    if name.had_by.get() == kind {
        return false;
    }
    match has(receiver, &name.id) {
        Some(true) => name.had_by.set(kind),
        known => return known == Some(false),
    }
    false
}

/// Whether `receiver` has an attribute `name`, if its type is one of the built-in ones known here.
pub fn has(receiver: &Value, name: &str) -> Option<bool> {
    names(receiver).map(|names| listed(names, name))
}

/// The attributes of `receiver`, if its type is one of the built-in ones known here.
pub fn names(receiver: &Value) -> Option<&'static [&'static str]> {
    Some(match receiver {
        Value::Int(_) | Value::Bool(_) | Value::BigInt(_) => &INT,
        Value::Float(_) => &FLOAT,
        Value::Str(_) => &STR,
        Value::List(_) => &LIST,
        Value::Tuple(items) if items.class().is_none() => &TUPLE,
        Value::Dict(dict) if matches!(dict.borrow().kind, DictKind::Plain) => &DICT,
        Value::Set(_) => &SET,
        Value::FrozenSet(_) => &FROZENSET,
        Value::Bytes(_) => &BYTES,
        _ => return None,
    })
}

/// Whether sorted `names` holds `name`. A binary search compares whole strings through `memcmp` at
/// every step; this narrows to the names with the same first byte by comparing single bytes, then
/// compares only names of the same length.
fn listed(names: &[&str], name: &str) -> bool {
    let Some(&first) = name.as_bytes().first() else {
        return names.contains(&name);
    };
    let start = names.partition_point(|listed| listed.as_bytes().first().is_some_and(|&b| b < first));
    names
        .get(start..)
        .unwrap_or_default()
        .iter()
        .take_while(|listed| listed.as_bytes().first() == Some(&first))
        .any(|listed| listed.len() == name.len() && *listed == name)
}

#[cfg(test)]
mod tests {
    use super::{BYTES, DICT, FLOAT, FROZENSET, INT, LIST, SET, STR, TUPLE, listed};

    #[test]
    fn method_names_are_sorted_and_found() {
        let tables: [&[&str]; 9] = [&INT, &FLOAT, &STR, &LIST, &TUPLE, &DICT, &SET, &FROZENSET, &BYTES];
        let probes = ["", "_", "__", "a", "get", "upper", "zfill", "__add__", "__zz__", "~", "é", "getx", "ge"];
        for names in tables {
            assert!(names.windows(2).all(|pair| pair[0] < pair[1]), "names must be sorted and distinct");
            for name in names.iter().copied().chain(probes) {
                assert_eq!(listed(names, name), names.binary_search(&name).is_ok(), "{name}");
            }
        }
    }
}
