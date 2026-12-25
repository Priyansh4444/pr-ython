//! The hash of dictionary and set keys. Numbers, `None` and tuples of them have the hash that
//! `CPython` gives them, since it shows in the order of a set. Those of strings differ between
//! runs of `CPython`, so any will do, and so will any for what has an address for a hash there.

use super::super::enums::{hashes_as_text, plain_of};
use super::super::shared::wide;
use super::{Hasher64, IntKey, Key, KeyRef, StrKey, TextKey, TupleKey, Value};
use indexmap::Equivalent;
use num_traits::{CheckedEuclid, ToPrimitive};
use std::hash::{BuildHasher, Hash, Hasher};

/// Something to look for among keys.
pub trait Query: Equivalent<Key> {
    fn hash(&self) -> u64;

    /// Whether comparing it takes no longer than comparing hashes.
    fn plain(&self) -> bool;

    /// The hash as a dict uses it. A word follows from the low bits of where it goes, so numbers
    /// in a row share a cache line of the index, as in `CPython`, but others have to be spread.
    #[inline]
    fn spot(&self) -> u32 {
        if self.plain() { low(self.hash()) } else { spread(self.hash()) }
    }
}

impl Query for KeyRef<'_> {
    #[inline]
    fn hash(&self) -> u64 {
        of(self.0)
    }

    #[inline]
    fn plain(&self) -> bool {
        is_text(self.0)
    }
}

impl Query for Key {
    #[inline]
    fn hash(&self) -> u64 {
        of(&self.0)
    }

    #[inline]
    fn plain(&self) -> bool {
        is_text(&self.0)
    }
}

impl Query for IntKey {
    #[inline]
    fn hash(&self) -> u64 {
        integer(self.0)
    }

    #[inline]
    fn plain(&self) -> bool {
        false
    }
}

impl Query for StrKey<'_> {
    #[inline]
    fn hash(&self) -> u64 {
        text(self.0.as_bytes())
    }

    #[inline]
    fn plain(&self) -> bool {
        true
    }
}

impl Query for TextKey<'_> {
    #[inline]
    fn hash(&self) -> u64 {
        text(self.0.as_bytes())
    }

    #[inline]
    fn plain(&self) -> bool {
        true
    }
}

impl Query for TupleKey<'_> {
    fn hash(&self) -> u64 {
        tuple(self.0)
    }

    fn plain(&self) -> bool {
        false
    }
}

/// Whether a key is a string, which members of an enumeration can be too.
#[inline]
fn is_text(key: &Value) -> bool {
    match key {
        Value::Str(_) => true,
        Value::Instance(object) => matches!(plain_of(object), Some(Value::Str(_))),
        _ => false,
    }
}

/// The low half of a word.
pub const fn low(word: u64) -> u32 {
    let [a, b, c, d, ..] = word.to_le_bytes();
    u32::from_le_bytes([a, b, c, d])
}

/// Spreads every bit of a word over the result.
fn mix(word: u64, factor: u64) -> u64 {
    let product = u128::from(word).wrapping_mul(u128::from(factor));
    let half = |part: u128| u64::try_from(part & u128::from(u64::MAX)).unwrap_or_default();
    half(product) ^ half(product >> 64)
}

fn spread(hash: u64) -> u32 {
    low(mix(hash >> 3, 0x9e37_79b9_7f4a_7c15)) & !7 | low(hash & 7)
}

/// The hash of a value that may be a key.
#[inline]
pub fn of(value: &Value) -> u64 {
    match value {
        Value::Int(number) => integer(*number),
        Value::Str(string) => text(string.as_bytes()),
        _ => other(value),
    }
}

const fn word(bytes: [u8; 4]) -> u64 {
    let [a, b, c, d] = bytes;
    u64::from_le_bytes([a, b, c, d, 0, 0, 0, 0])
}

/// Short strings are what most dicts are used with. All hashes of strings fit in 32 bits, and the
/// empty string's is always 0.
#[inline]
fn text(bytes: &[u8]) -> u64 {
    let len = bytes.len();
    let (a, b) = match *bytes {
        [] => return 0,
        [a] => (u64::from(a), 0),
        [a, b] => (u64::from(u16::from_le_bytes([a, b])), 0),
        [a, b, c] => (u64::from(u16::from_le_bytes([a, b])), u64::from(c)),
        _ if len > 16 => return u64::from(low(hashed(|state| state.write(bytes)))),
        _ => match (bytes.first_chunk(), bytes.last_chunk()) {
            (Some(first), Some(last)) => (u64::from_le_bytes(*first), u64::from_le_bytes(*last)),
            _ => match (bytes.first_chunk(), bytes.last_chunk()) {
                (Some(first), Some(last)) => (word(*first), word(*last)),
                _ => (0, 0),
            },
        },
    };
    let length = u64::try_from(len).unwrap_or_default();
    u64::from(low(mix(a ^ 0x2d35_8dcc_aa6c_78a5, b ^ 0x8bb8_4b93_962e_acc9 ^ length)))
}

fn hashed(write: impl FnOnce(&mut <Hasher64 as BuildHasher>::Hasher)) -> u64 {
    let mut state = Hasher64::default().build_hasher();
    write(&mut state);
    state.finish()
}

const MODULUS: u64 = (1 << 61) - 1;

/// A number's remainder, with its sign. -1 stands for an error in `CPython`.
const fn signed(magnitude: u64, negative: bool) -> u64 {
    match if negative { magnitude.wrapping_neg() } else { magnitude } {
        u64::MAX => u64::MAX.wrapping_sub(1),
        hash => hash,
    }
}

#[inline]
const fn integer(number: i64) -> u64 {
    let magnitude = number.unsigned_abs();
    signed(if magnitude < MODULUS { magnitude } else { magnitude % MODULUS }, number < 0)
}

/// Multiplying by a power of two rotates the bits of a number within the modulus, which has 61.
fn float(number: f64) -> u64 {
    let bits = number.to_bits();
    if number.is_nan() {
        return bits;
    }
    let negative = number.is_sign_negative();
    if number.is_infinite() {
        return signed(314_159, negative);
    }
    let exponent = i64::try_from((bits >> 52) & 0x7ff).unwrap_or_default();
    let fraction = bits & ((1 << 52) - 1);
    let significand = if exponent == 0 { fraction } else { fraction | (1 << 52) };
    let shift = u32::try_from(exponent.max(1).saturating_sub(1075).rem_euclid(61)).unwrap_or_default();
    // Below 2^53 and so already a remainder.
    let rotated = (significand.wrapping_shl(shift) & MODULUS) | significand.wrapping_shr(61u32.saturating_sub(shift));
    signed(if rotated == MODULUS { 0 } else { rotated }, negative)
}

/// `xxHash` of the items' hashes.
fn tuple(items: &[Value]) -> u64 {
    const FIVE: u64 = 2_870_177_450_012_600_261;
    let mut sum = FIVE;
    for item in items {
        let lane = of(item).wrapping_mul(14_029_467_366_897_019_727);
        sum = sum.wrapping_add(lane).rotate_left(31).wrapping_mul(11_400_714_785_074_694_791);
    }
    let length = u64::try_from(items.len()).unwrap_or_default();
    match sum.wrapping_add(length ^ FIVE ^ 0x35_d373) {
        u64::MAX => 1_546_275_796,
        hash => hash,
    }
}

fn big(number: &num_bigint::BigInt) -> u64 {
    let remainder = number.magnitude().checked_rem_euclid(&MODULUS.into());
    let magnitude = remainder.and_then(|remainder| remainder.to_u64()).unwrap_or_default();
    signed(magnitude, number.sign() == num_bigint::Sign::Minus)
}

#[inline(never)]
fn other(value: &Value) -> u64 {
    match value {
        Value::Bool(flag) => u64::from(*flag),
        Value::Float(number) => float(*number),
        Value::BigInt(number) => big(number),
        Value::Tuple(items) => tuple(items),
        Value::None => 0xfca8_6420,
        Value::Bytes(bytes) => text(bytes),
        Value::Instance(object) if let Some(plain) = plain_of(object) => of(&plain),
        Value::Obj(object) if let Some(plain) = object.plain() => of(&plain),
        Value::Instance(object) if let Some(identity) = object.dict.borrow().identity() => identity.hash,
        _ => hashed(|state| address(value, state)),
    }
}

/// Hashes what has no hash that anyone could expect.
fn address<H: Hasher>(value: &Value, state: &mut H) {
    use std::rc::Rc;
    match value {
        Value::Instance(object) => state.write_usize(Rc::as_ptr(object).addr()),
        Value::Class(class) => state.write_usize(Rc::as_ptr(class).addr()),
        Value::Func(function) => state.write_usize(Rc::as_ptr(function).addr()),
        Value::Exc(error) => state.write_usize(Rc::as_ptr(error).addr()),
        Value::FrozenSet(items) => state.write_usize(items.len()),
        Value::Range(range) => state.write_u64(range.0.cast_unsigned()),
        Value::Obj(object) => object.hash_into(state),
        Value::Type(kind) => state.write(kind.name().as_bytes()),
        Value::ExcType(kind) => state.write(kind.name().as_bytes()),
        Value::Module(name) | Value::Builtin(name) => state.write(name.as_bytes()),
        _ => {}
    }
}

impl Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(of(&self.0));
    }
}

/// What the order of a set depends on.
#[derive(Clone, Copy, Debug, Default)]
pub struct Order {
    /// There is a member whose hash is always the same.
    pub fixed: bool,
    /// There is one whose hash differs between runs of `CPython`.
    pub random: bool,
    /// There is one whose hash is not `CPython`'s, which might be any.
    pub unknown: bool,
}

impl Order {
    #[inline]
    pub fn add(&mut self, key: &Value) {
        match key {
            Value::Str(_) => self.random = true,
            Value::Int(_) => self.fixed = true,
            _ => self.add_other(key),
        }
    }

    fn add_other(&mut self, key: &Value) {
        match key {
            Value::Float(number) if number.is_nan() => self.unknown = true,
            Value::Str(_) | Value::Bytes(_) => self.random = true,
            Value::Int(_) | Value::Bool(_) | Value::Float(_) | Value::BigInt(_) | Value::None => self.fixed = true,
            Value::Tuple(items) => items.iter().for_each(|item| self.add(item)),
            Value::Instance(object) if let Some(plain) = plain_of(object) => self.add(&plain),
            Value::Obj(object) if let Some(plain) = object.plain() => self.add(&plain),
            Value::Instance(object) if object.dict.borrow().identity().is_some_and(|identity| !identity.seeded) => {
                self.fixed = true;
            }
            _ if hashes_as_text(key) => self.random = true,
            _ => self.unknown = true,
        }
    }

    pub const fn join(&mut self, other: Self) {
        self.fixed |= other.fixed;
        self.random |= other.random;
        self.unknown |= other.unknown;
    }
}

/// An entry of an index: where a key is, and some of its hash.
#[derive(Clone, Copy, Debug)]
pub(super) struct Slot {
    pub hash: u32,
    pub at: u32,
}

impl Slot {
    /// Nothing has ever been in this slot.
    pub const FREE: u32 = u32::MAX;
    /// Set where what was in a slot is gone, but a search has to go on behind it.
    const GONE: u32 = 1 << 31;

    pub fn empty(count: usize) -> Box<[Self]> {
        vec![Self { hash: 0, at: Self::FREE }; count].into_boxed_slice()
    }

    /// The position it has, if any.
    #[inline]
    pub const fn position(self) -> Option<usize> {
        if self.at >= Self::GONE { None } else { Some(wide(self.at)) }
    }

    /// Notes that the entry is gone. The slot still knows its position.
    pub const fn vacate(&mut self) {
        self.at |= Self::GONE;
    }

    /// The position that the entry had which is gone from here.
    pub const fn vacant(self) -> Option<usize> {
        if self.at == Self::FREE || self.at < Self::GONE { None } else { Some(wide(self.at & !Self::GONE)) }
    }
}

/// A position as an index has it. Entries of which there are more take 32 GiB.
pub(super) fn narrow(at: usize) -> u32 {
    u32::try_from(at).ok().filter(|at| *at < Slot::GONE.wrapping_sub(1)).unwrap_or_else(|| std::process::abort())
}
