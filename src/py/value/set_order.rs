//! Reconstruct the table only when Python code observes a numeric set's order.
//! The ordinary membership and insertion paths still use the runtime's hash function.

use super::{Key, KeyState, Value};
use indexmap::IndexSet;
use std::ops::Deref;

type Keys = IndexSet<Key, KeyState>;

#[derive(Debug, Default)]
pub struct KeySet {
    keys: Keys,
    incremental: bool,
}

impl Deref for KeySet {
    type Target = Keys;

    fn deref(&self) -> &Keys {
        &self.keys
    }
}

// Copying a Python set may change its capacity or insertion order.
impl Clone for KeySet {
    fn clone(&self) -> Self {
        Self { keys: self.keys.clone(), incremental: false }
    }
}

impl FromIterator<Key> for KeySet {
    fn from_iter<T: IntoIterator<Item = Key>>(iter: T) -> Self {
        Self { keys: iter.into_iter().collect(), incremental: false }
    }
}

impl KeySet {
    /// As the default, with room for `capacity` elements.
    pub fn with_capacity(capacity: usize) -> Self {
        Self { incremental: false, ..Self::incremental(capacity) }
    }

    /// The interpreter has seen every insertion since the table was empty.
    pub fn incremental(capacity: usize) -> Self {
        Self { keys: Keys::with_capacity_and_hasher(capacity, KeyState::default()), incremental: true }
    }

    pub fn insert(&mut self, key: Key) -> bool {
        self.keys.insert(key)
    }

    pub fn into_keys(self) -> Keys {
        self.keys
    }

    /// Removals leave tombstones and bulk updates may pre-size the table.
    pub const fn untracked_mut(&mut self) -> &mut Keys {
        self.incremental = false;
        &mut self.keys
    }

    pub(super) fn numeric_order(&self) -> Option<Vec<Value>> {
        if !self.incremental || usize::BITS != 64 {
            return None;
        }
        let hashes: Vec<_> = self.iter().map(|key| numeric_hash(&key.0)).collect::<Option<_>>()?;
        let mut slots = vec![None; 8];
        for (index, &hash) in hashes.iter().enumerate() {
            place(&mut slots, index, hash)?;
            let used = index.checked_add(1)?;
            if used.checked_mul(5)? >= slots.len().checked_sub(1)?.checked_mul(3)? {
                let target = used.checked_mul(if used > 50_000 { 2 } else { 4 })?;
                let size = target.checked_add(1)?.checked_next_power_of_two()?;
                let mut resized = vec![None; size];
                // CPython re-inserts occupied slots in table order, not insertion order.
                for old in slots.into_iter().flatten() {
                    place(&mut resized, old, *hashes.get(old)?)?;
                }
                slots = resized;
            }
        }
        slots.into_iter().flatten().map(|index| Some(self.get_index(index)?.0.clone())).collect()
    }
}

/// `CPython`'s 64-bit numeric hash reduces a signed significand modulo 2^61 - 1.
/// Multiplying by a power of two rotates its bits within that modulus.
pub fn numeric_hash(value: &Value) -> Option<usize> {
    const MODULUS: u128 = (1 << 61) - 1;
    let (negative, magnitude) = match value {
        Value::Bool(b) => return Some(usize::from(*b)),
        Value::Int(i) => (i.is_negative(), u128::from(i.unsigned_abs())),
        Value::Float(x) if x.is_infinite() => (x.is_sign_negative(), 314_159),
        Value::Float(x) if x.is_finite() => {
            let bits = x.to_bits();
            let exponent = i32::try_from((bits >> 52) & 2047).ok()?;
            let fraction = bits & ((1 << 52) - 1);
            let significand = if exponent == 0 { fraction } else { fraction | (1 << 52) };
            let shift = exponent.max(1).checked_sub(1075)?.rem_euclid(61);
            (x.is_sign_negative(), u128::from(significand) << shift)
        }
        // NaN's hash depends on object identity.
        _ => return None,
    };
    let hash = i64::try_from(magnitude % MODULUS).ok()?;
    let signed = if negative { hash.checked_neg()? } else { hash };
    usize::try_from(if signed == -1 { -2 } else { signed }.cast_unsigned()).ok()
}

/// An empty slot terminates the probe since keys are already unique.
fn place(slots: &mut [Option<usize>], index: usize, mut hash: usize) -> Option<()> {
    let mask = slots.len().checked_sub(1)?;
    let mut start = hash & mask;
    loop {
        let last = start.checked_add(9)?;
        let end = if last <= mask { last } else { start };
        if let Some(slot) = slots.get_mut(start..=end)?.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(index);
            return Some(());
        }
        hash >>= 5;
        start = start.wrapping_mul(5).wrapping_add(1).wrapping_add(hash) & mask;
    }
}
