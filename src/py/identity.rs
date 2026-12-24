//! `hash()` and `id()`. Numbers and what is made of them hash as in `CPython`. It hashes text with a
//! key of the process and objects by their address, so any number will do that is as consistent.

use super::interp::{Ex, Interp, R, unsupported};
use super::keys::{Hashing, hashing};
use super::objects::Obj;
use super::value::{Key, ListItems, Value, hash as fixed, is_hashable, range_len};
use super::{datetime::Time, shared::Text};
use num_bigint::Sign;
use num_traits::Euclid;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::rc::{Rc, Weak};

/// How many objects there may be to look through for each new one whose address is asked for.
const MOST_OBJECTS: usize = 5000;

thread_local! {
    static KEY: RandomState = RandomState::new();
    /// Whether some hash was asked for that differs between runs of `CPython`.
    static SEEDED: Cell<bool> = const { Cell::new(false) };
    /// The objects whose address the program knows.
    static KNOWN: RefCell<HashMap<usize, Weak<dyn Any>>> = RefCell::new(HashMap::new());
}

/// No object hashes to -1, which stands for an error.
const fn valid(hash: u64) -> i64 {
    if hash == u64::MAX { -2 } else { hash.cast_signed() }
}

/// What keeps a value from being hashed: itself or a part of it.
pub fn unhashable(value: &Value) -> &Value {
    match value {
        Value::Tuple(items) => items.iter().find(|item| !is_hashable(item)).map_or(value, unhashable),
        _ => value,
    }
}

/// Runs what computes a hash, and tells whether it may differ between runs of `CPython`.
pub fn watched<T>(run: impl FnOnce() -> R<T>) -> R<(T, bool)> {
    let before = SEEDED.replace(false);
    let result = run();
    let seeded = SEEDED.replace(before);
    // One from before may be kept somewhere.
    result.map(|hash| (hash, seeded || before))
}

pub fn hash(interp: &mut Interp, value: &Value) -> R<i64> {
    if is_hashable(value)
        && let Some(plain) = super::enums::hashed_by(value)
    {
        return hash(interp, &plain);
    }
    if let Value::Instance(object) = value
        && let Hashing::Code(method) = hashing(&object.class)
    {
        return interp.object_hash(value, object, method).map(u64::cast_signed);
    }
    Ok(match value {
        Value::Bool(_) | Value::Int(_) => fixed::of(value).cast_signed(),
        Value::Float(number) if !number.is_nan() => fixed::of(value).cast_signed(),
        Value::None => 0xfca8_6420,
        Value::BigInt(number) => {
            let rest = number.magnitude().rem_euclid(&((1_u64 << 61) - 1).into());
            let rest = i64::try_from(rest).unwrap_or_default();
            valid(if number.sign() == Sign::Minus { rest.saturating_neg() } else { rest }.cast_unsigned())
        }
        Value::Str(text) if text.is_ascii() => hash_bytes(text.as_bytes()),
        Value::Str(text) => hash_text(text),
        Value::Bytes(bytes) => hash_bytes(bytes),
        Value::Tuple(items) => {
            let parts = items.iter().map(|item| hash(interp, item)).collect::<R<Vec<_>>>()?;
            hash_tuple(&parts)
        }
        Value::Range(range) => {
            let len = range_len(range.0, range.1, range.2);
            let (start, step) = (Value::Int(range.0), Value::Int(range.2));
            let (start, step) = match len {
                0 => (Value::None, Value::None),
                1 => (start, Value::None),
                _ => (start, step),
            };
            let Ok(len) = i64::try_from(len) else { return unsupported("hash() of a range this long") };
            hash_tuple(&[hash(interp, &Value::Int(len))?, hash(interp, &start)?, hash(interp, &step)?])
        }
        Value::FrozenSet(items) => {
            let parts = items.iter().map(|item| hash(interp, &item.0)).collect::<R<Vec<_>>>()?;
            hash_set(&parts)
        }
        Value::Instance(_) | Value::Class(_) | Value::Func(_) if is_hashable(value) => {
            SEEDED.set(true);
            id(value)?.rotate_right(4)
        }
        Value::Iter(_) => return unsupported("hash() of an iterator"),
        Value::Obj(object) if matches!(&**object, Obj::Time(Time::Delta(_))) => {
            return unsupported("hash() of a timedelta");
        }
        _ if is_hashable(value) => {
            SEEDED.set(true);
            valid(KEY.with(|key| key.hash_one(Key(value.clone()))))
        }
        _ => {
            let kind = unhashable(value).type_name();
            return Err(Interp::type_error(format!("unhashable type: '{kind}'")));
        }
    })
}

/// The keyed hash of `CPython` for text and bytes, which agree where the text takes one byte for
/// each character.
fn hash_bytes(bytes: &[u8]) -> i64 {
    if bytes.is_empty() {
        return 0;
    }
    SEEDED.set(true);
    let mut hasher = KEY.with(BuildHasher::build_hasher);
    hasher.write(bytes);
    valid(hasher.finish())
}

fn hash_text(text: &Text) -> i64 {
    let narrow: Option<Vec<u8>> = text.chars().map(|c| u8::try_from(c).ok()).collect();
    narrow.map_or_else(|| hash_bytes(text.as_bytes()), |narrow| hash_bytes(&narrow))
}

fn hash_tuple(parts: &[i64]) -> i64 {
    const PRIMES: [u64; 3] = [11_400_714_785_074_694_791, 14_029_467_366_897_019_727, 2_870_177_450_012_600_261];
    let [first, second, fifth] = PRIMES;
    let sum = parts.iter().fold(fifth, |sum, part| {
        sum.wrapping_add(part.cast_unsigned().wrapping_mul(second)).rotate_left(31).wrapping_mul(first)
    });
    let len = u64::try_from(parts.len()).unwrap_or_default();
    match sum.wrapping_add(len ^ (fifth ^ 0x0035_d373)) {
        u64::MAX => 1_546_275_796,
        sum => sum.cast_signed(),
    }
}

fn hash_set(parts: &[i64]) -> i64 {
    let mixed = parts.iter().fold(0, |sum, part| {
        let part = part.cast_unsigned();
        sum ^ ((part ^ 0x055b_4db3) ^ (part << 16)).wrapping_mul(3_644_798_167)
    });
    let len = u64::try_from(parts.len()).unwrap_or_default();
    let mixed = mixed ^ len.wrapping_add(1).wrapping_mul(1_927_868_237);
    match (mixed ^ (mixed >> 11) ^ (mixed >> 25)).wrapping_mul(69_069).wrapping_add(907_133_923) {
        u64::MAX => 590_923_713,
        hash => hash.cast_signed(),
    }
}

/// The address of an object. `CPython` may give that of an object which is gone to a new one, so
/// only those that are all alive are known to differ.
pub fn id(value: &Value) -> R<i64> {
    let object: Weak<dyn Any> = match value {
        Value::List(object) => Rc::<RefCell<ListItems>>::downgrade(object),
        Value::Dict(object) => Rc::<RefCell<super::value::Dict>>::downgrade(object),
        Value::Set(object) => Rc::<RefCell<super::value::KeySet>>::downgrade(object),
        Value::Instance(object) => Rc::<super::value::Instance>::downgrade(object),
        Value::Class(object) => Rc::<super::value::ClassObj>::downgrade(object),
        Value::Func(object) => Rc::<super::value::Function>::downgrade(object),
        Value::Obj(object) if super::bytearray::of(value).is_some() => Rc::<super::objects::Obj>::downgrade(object),
        _ => return unsupported(format!("id() of a {}", value.type_name())),
    };
    let address = object.as_ptr().cast::<()>().addr();
    KNOWN.with_borrow_mut(|known| {
        if !known.contains_key(&address) {
            if known.len() >= MOST_OBJECTS || known.values().any(|object| object.strong_count() == 0) {
                return Err(Ex::Unsupported("id() after another object is gone".into()));
            }
            known.insert(address, object);
        }
        i64::try_from(address).map_err(|_| Ex::Unsupported("an address out of range".into()))
    })
}
