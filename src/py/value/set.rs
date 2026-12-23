//! Sets, laid out as `CPython` lays them out: a set's order is that of its table, which depends on
//! the hashes of its members, on when they came and went, and on when the table grew. Every
//! operation goes about it as `CPython`'s does, so that the order comes out the same.

use super::super::shared::wide;
use super::hash::{Order, Query, Slot, low, narrow};
use super::{Key, Map, Value};

/// How many slots in a row a search looks at before it jumps.
const RUN: usize = 9;
const SMALLEST: usize = 8;

#[derive(Debug, Default)]
pub struct KeySet {
    /// Empty until there is a member. Otherwise there are always free slots.
    slots: Box<[Slot]>,
    /// The members, and [`Value::Undef`] for removed ones.
    entries: Vec<Key>,
    holes: u32,
    /// Where `pop` looks first.
    finger: usize,
    order: Order,
    /// Whether a hash had more bits than the slots store, so that they have to be calculated again.
    wide: bool,
}

/// What a slot stores of a hash.
#[inline]
const fn folded(hash: u64) -> u32 {
    low(hash) ^ low(hash >> 32)
}

/// The slots that `CPython` looks at for a hash: in rows, each starting where this says.
struct Rows {
    mask: usize,
    start: usize,
    rest: u64,
}

impl Rows {
    #[inline]
    const fn new(hash: u64, slots: usize) -> Self {
        let mask = slots.wrapping_sub(1);
        Self { mask, start: wide(low(hash)) & mask, rest: hash }
    }

    #[inline]
    const fn row(&self) -> std::ops::Range<usize> {
        let end = self.start.saturating_add(RUN);
        self.start..if end <= self.mask { end } else { self.start }.saturating_add(1)
    }

    const fn jump(&mut self) {
        self.rest >>= 5;
        let word = wide(low(self.rest)) | wide(low(self.rest >> 32)) << 32;
        self.start = self.start.wrapping_mul(5).wrapping_add(1).wrapping_add(word) & self.mask;
    }
}

/// The first free slot for a hash.
#[inline]
fn free(slots: &[Slot], hash: u64) -> usize {
    let mut rows = Rows::new(hash, slots.len());
    while let Some(row) = slots.get(rows.row()) {
        if let Some(at) = row.iter().position(|slot| slot.at == Slot::FREE) {
            return rows.start.saturating_add(at);
        }
        rows.jump();
    }
    0
}

impl KeySet {
    pub const fn len(&self) -> usize {
        self.entries.len().saturating_sub(wide(self.holes))
    }

    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The members in the set's order.
    pub fn iter(&self) -> impl Iterator<Item = &Key> {
        let at = self.slots.iter().filter_map(|slot| slot.position());
        at.filter_map(|at| self.entries.get(at))
    }

    /// The next member in the set's order from this slot, and the slot after it.
    pub fn next_from(&self, slot: usize) -> Option<(usize, &Key)> {
        let rest = self.slots.get(slot..)?;
        let (at, position) = rest.iter().enumerate().find_map(|(at, slot)| Some((at, slot.position()?)))?;
        Some((slot.saturating_add(at).saturating_add(1), self.entries.get(position)?))
    }

    /// The members in the set's order, with their hashes, which the slots know unless one is wide.
    fn hashed(&self) -> impl Iterator<Item = (u64, &Key)> {
        self.slots.iter().filter_map(|slot| {
            let key = self.entries.get(slot.position()?)?;
            Some((if self.wide { key.hash() } else { u64::from(slot.hash) }, key))
        })
    }

    /// Whether `CPython` can have the same order, if only with the right hashes of strings.
    pub const fn ordered(&self, seeded: bool) -> bool {
        self.len() <= 1 || !(self.order.unknown || self.order.random && seeded)
    }

    /// Notes that what is unknown of another set's order is so of this one's.
    pub const fn follow(&mut self, other: &Self) {
        self.order.unknown |= other.order.unknown;
    }

    /// Notes that the members did not get here the way they would in `CPython`.
    pub const fn disorder(&mut self) {
        self.order.unknown |= self.order.fixed;
    }

    /// The slot and the position of a key, or else the slot where it belongs: the last on the way
    /// whose member is gone, or else the free one at the end.
    #[inline]
    fn find<Q: Query + ?Sized>(&self, hash: u64, key: &Q) -> Result<(usize, usize), usize> {
        let short = folded(hash);
        let mut vacant = None;
        let mut rows = Rows::new(hash, self.slots.len());
        while let Some(row) = self.slots.get(rows.row()) {
            for (at, slot) in (rows.start..).zip(row) {
                if let Some(position) = slot.position() {
                    if slot.hash == short && self.entries.get(position).is_some_and(|other| key.equivalent(other)) {
                        return Ok((at, position));
                    }
                } else if slot.at == Slot::FREE {
                    return Err(vacant.unwrap_or(at));
                } else {
                    vacant = Some(at);
                }
            }
            rows.jump();
        }
        Err(0)
    }

    #[inline]
    pub fn contains<Q: Query + ?Sized>(&self, key: &Q) -> bool {
        self.has(key.hash(), key)
    }

    #[inline]
    fn has<Q: Query + ?Sized>(&self, hash: u64, key: &Q) -> bool {
        !self.slots.is_empty() && self.find(hash, key).is_ok()
    }

    /// Adds a key, and says whether it is new.
    #[inline]
    pub fn insert(&mut self, key: Key) -> bool {
        let hash = key.hash();
        let Err(at) = self.place(hash, &key) else { return false };
        self.put(at, hash, key);
        true
    }

    /// Like [`Self::insert`], with the key itself made only if it is new.
    #[inline]
    pub fn add<Q: Query + ?Sized>(&mut self, key: &Q, own: impl FnOnce() -> Key) -> bool {
        self.add_hashed(key.hash(), key, own)
    }

    #[inline]
    fn add_hashed<Q: Query + ?Sized>(&mut self, hash: u64, key: &Q, own: impl FnOnce() -> Key) -> bool {
        let Err(at) = self.place(hash, key) else { return false };
        self.put(at, hash, own());
        true
    }

    /// The set that results from adding these keys, all different, to an empty one.
    fn of_distinct<'a>(keys: impl Iterator<Item = (u64, &'a Key)>) -> Self {
        let mut set = Self { slots: Slot::empty(SMALLEST), ..Self::default() };
        for (hash, key) in keys {
            set.put(free(&set.slots, hash), hash, key.clone());
        }
        set
    }

    /// Like [`Self::find`], in a set that may have no table yet.
    #[inline]
    fn place<Q: Query + ?Sized>(&mut self, hash: u64, key: &Q) -> Result<(usize, usize), usize> {
        if self.slots.is_empty() {
            self.slots = Slot::empty(SMALLEST);
        }
        self.find(hash, key)
    }

    /// Puts a new key where [`Self::find`] says it belongs.
    #[inline]
    fn put(&mut self, at: usize, hash: u64, key: Key) {
        self.wide |= hash >> 32 != 0;
        self.order.add(&key.0);
        let Some(slot) = self.slots.get_mut(at) else { return };
        if let Some(position) = slot.vacant()
            && let Some(entry) = self.entries.get_mut(position)
        {
            *entry = key;
            *slot = Slot { hash: folded(hash), at: narrow(position) };
            self.holes = self.holes.saturating_sub(1);
            return;
        }
        *slot = Slot { hash: folded(hash), at: narrow(self.entries.len()) };
        self.entries.push(key);
        if self.full(0) {
            self.grow();
        }
    }

    /// Whether `more` members are too many for the table.
    const fn full(&self, more: usize) -> bool {
        let slots = if self.slots.is_empty() { SMALLEST } else { self.slots.len() };
        let used = self.entries.len().saturating_add(more);
        used.saturating_mul(5) >= slots.saturating_sub(1).saturating_mul(3)
    }

    fn grow(&mut self) {
        let used = self.len();
        self.resize(used.saturating_mul(if used > 50_000 { 2 } else { 4 }));
    }

    /// Makes a table of more than `count` slots, with the members in the order of the old one.
    #[cold]
    fn resize(&mut self, count: usize) {
        let mut slots = Slot::empty(count.saturating_add(1).next_power_of_two().max(SMALLEST));
        let mut entries = Vec::with_capacity(self.len());
        for old in &self.slots {
            let Some(entry) = old.position().and_then(|at| self.entries.get_mut(at)) else { continue };
            let key = Key(std::mem::replace(&mut entry.0, Value::Undef));
            let hash = if self.wide { key.hash() } else { u64::from(old.hash) };
            if let Some(slot) = slots.get_mut(free(&slots, hash)) {
                *slot = Slot { hash: old.hash, at: narrow(entries.len()) };
            }
            entries.push(key);
        }
        (self.slots, self.entries, self.holes) = (slots, entries, 0);
    }

    fn vacate(&mut self, slot: usize, position: usize) -> Option<Key> {
        if let Some(slot) = self.slots.get_mut(slot) {
            slot.vacate();
        }
        self.holes = self.holes.saturating_add(1);
        self.entries.get_mut(position).map(|entry| Key(std::mem::replace(&mut entry.0, Value::Undef)))
    }

    /// Removes a key, and says whether it was there.
    #[inline]
    pub fn remove<Q: Query + ?Sized>(&mut self, key: &Q) -> bool {
        self.remove_hashed(key.hash(), key)
    }

    #[inline]
    fn remove_hashed<Q: Query + ?Sized>(&mut self, hash: u64, key: &Q) -> bool {
        if self.slots.is_empty() {
            return false;
        }
        let found = self.find(hash, key);
        found.is_ok_and(|(slot, position)| self.vacate(slot, position).is_some())
    }

    pub fn pop(&mut self) -> Option<Key> {
        if self.is_empty() {
            return None;
        }
        let start = self.finger & self.slots.len().wrapping_sub(1);
        let (before, after) = self.slots.split_at_checked(start)?;
        let found = |slots: &[Slot], from: usize| {
            let at = slots.iter().position(|slot| slot.position().is_some())?;
            Some((at.saturating_add(from), slots.get(at)?.position()?))
        };
        let (slot, position) = found(after, start).or_else(|| found(before, 0))?;
        self.finger = slot.saturating_add(1);
        self.vacate(slot, position)
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Adds the members of another set.
    pub fn merge(&mut self, other: &Self) {
        if other.is_empty() {
            return;
        }
        if self.full(other.len()) {
            self.resize(self.len().saturating_add(other.len()).saturating_mul(2));
        }
        if !self.entries.is_empty() {
            for (hash, key) in other.hashed() {
                self.add_hashed(hash, key, || key.clone());
            }
            self.order.join(other.order);
            return;
        }
        self.order.join(other.order);
        self.wide |= other.wide;
        let size = self.slots.len().max(SMALLEST);
        if size == other.slots.len() && other.holes == 0 {
            (self.slots, self.entries) = (other.slots.clone(), other.entries.clone());
            return;
        }
        if self.slots.is_empty() {
            self.slots = Slot::empty(SMALLEST);
        }
        self.entries.reserve(other.len());
        for slot in &other.slots {
            let Some(key) = slot.position().and_then(|at| other.entries.get(at)) else { continue };
            let hash = if other.wide { key.hash() } else { u64::from(slot.hash) };
            if let Some(new) = self.slots.get_mut(free(&self.slots, hash)) {
                *new = Slot { hash: slot.hash, at: narrow(self.entries.len()) };
            }
            self.entries.push(key.clone());
        }
    }

    /// Adds the keys of a dict.
    pub fn merge_dict(&mut self, dict: &Map) {
        if self.full(dict.len()) {
            self.resize(self.len().saturating_add(dict.len()).saturating_mul(2));
        }
        self.extend(dict.keys().cloned());
    }

    pub fn union(&self, other: &Self) -> Self {
        let mut result = self.clone();
        if !std::ptr::eq(self, other) {
            result.merge(other);
        }
        result
    }

    pub fn intersection(&self, other: &Self) -> Self {
        if std::ptr::eq(self, other) {
            return self.clone();
        }
        let (small, large) = if other.len() > self.len() { (self, other) } else { (other, self) };
        let mut result = Self::of_distinct(small.hashed().filter(|(hash, key)| large.has(*hash, *key)));
        result.follow(self);
        result.follow(other);
        result
    }

    pub fn difference(&self, other: &Self) -> Self {
        if self.len() >> 2 > other.len() {
            let mut result = self.clone();
            result.subtract(other);
            return result;
        }
        let mut result = Self::of_distinct(self.hashed().filter(|(hash, key)| !other.has(*hash, *key)));
        result.follow(self);
        result
    }

    pub fn subtract(&mut self, other: &Self) {
        if other.len() >> 3 > self.len() {
            let common = self.intersection(other);
            self.discard_all(common.iter());
        } else {
            self.discard_all(other.iter());
        }
    }

    /// Removes all these keys, and the holes they leave if those are many.
    pub fn discard_all<'a>(&mut self, keys: impl Iterator<Item = &'a Key>) {
        for key in keys {
            self.remove(key);
        }
        if wide(self.holes) > self.slots.len().saturating_sub(1) >> 2 {
            self.grow();
        }
    }

    pub fn symmetric_difference(&self, other: &Self) -> Self {
        let mut result = other.clone();
        result.toggle(self);
        result
    }

    /// Adds the members of `other` that are not there, and removes those that are.
    pub fn toggle(&mut self, other: &Self) {
        self.order.join(other.order);
        for (hash, key) in other.hashed() {
            if !self.remove_hashed(hash, key) {
                self.add_hashed(hash, key, || key.clone());
            }
        }
    }
}

/// A copy has the order that `set.copy` gives it.
impl Clone for KeySet {
    fn clone(&self) -> Self {
        let mut copy = Self::default();
        copy.merge(self);
        copy
    }
}

impl Extend<Key> for KeySet {
    fn extend<T: IntoIterator<Item = Key>>(&mut self, keys: T) {
        for key in keys {
            self.insert(key);
        }
    }
}

impl FromIterator<Key> for KeySet {
    fn from_iter<T: IntoIterator<Item = Key>>(keys: T) -> Self {
        let mut set = Self::default();
        set.extend(keys);
        set
    }
}
