//! The hash of dictionary and set keys.

use super::{Hasher64, Value};
use num_traits::ToPrimitive;
use std::cmp::Ordering;
use std::hash::{BuildHasher, Hasher};

/// Hashes keys like `Hasher64`, except for integers, which programs tend to use in order.
/// Eight in a row share a cache line of the table; `CPython` gets the same effect by using
/// an integer as its own hash. The blocks of eight are scattered.
#[derive(Clone, Debug, Default)]
pub struct KeyState(Hasher64);

impl BuildHasher for KeyState {
    type Hasher = KeyHasher;

    fn build_hasher(&self) -> KeyHasher {
        KeyHasher { rest: self.0.build_hasher(), number: None }
    }
}

pub struct KeyHasher {
    rest: <Hasher64 as BuildHasher>::Hasher,
    number: Option<u64>,
}

impl Hasher for KeyHasher {
    /// A key that is a number, and the only thing hashed.
    fn write_i64(&mut self, number: i64) {
        self.number = Some(scatter(number.cast_unsigned()));
    }

    fn write(&mut self, bytes: &[u8]) {
        self.rest.write(bytes);
    }

    fn write_u8(&mut self, byte: u8) {
        self.rest.write_u8(byte);
    }

    fn write_u64(&mut self, word: u64) {
        self.rest.write_u64(word);
    }

    fn write_usize(&mut self, word: usize) {
        self.rest.write_usize(word);
    }

    fn finish(&self) -> u64 {
        self.number.unwrap_or_else(|| self.rest.finish())
    }
}

/// Spreads every bit of a word over the result.
pub(super) fn mix(word: u64) -> u64 {
    let product = u128::from(word).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let half = |part: u128| u64::try_from(part & u128::from(u64::MAX)).unwrap_or_default();
    half(product) ^ half(product >> 64)
}

fn scatter(number: u64) -> u64 {
    let block = mix(number >> 3);
    // The table takes the place from the low bits and a tag from the top seven, which tells
    // the members of a block apart.
    ((block & !7) | (number & 7)) ^ (number << 61)
}

/// The integer a number is equal to, if it has 64 bits.
pub(super) fn integer(value: &Value) -> Option<i64> {
    match value {
        Value::Int(i) => Some(*i),
        Value::Bool(b) => Some(i64::from(*b)),
        Value::Float(f) if is_whole(*f) => f.to_i64(),
        _ => None,
    }
}

pub(super) fn is_whole(number: f64) -> bool {
    number.fract().partial_cmp(&0.0) == Some(Ordering::Equal)
}
