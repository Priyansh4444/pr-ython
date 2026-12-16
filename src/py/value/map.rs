//! The hash table of a Python dict: entries in insertion order, and an index to find them by. Most
//! dicts are records of a few keys, which take no index: comparing the hashes of so few entries is
//! as fast.

use super::super::shared::wide;
use super::{Key, KeyState, Value};
use hashbrown::HashTable;
use hashbrown::hash_table::Entry as Slot;
use indexmap::Equivalent;
use std::hash::{BuildHasher, Hash};

/// Holes that are never worth closing.
const FEW: u32 = 32;
/// The most entries, with holes, that a dict without an index has.
const SMALL: usize = 8;

#[derive(Clone, Debug)]
pub struct Entry {
    hash: u64,
    /// [`Value::Undef`] in a hole, which is what a removed entry leaves behind. Others keep their
    /// position, so removing takes no longer in a large dict than in a small one.
    key: Key,
    value: Value,
}

impl Entry {
    pub const fn live(&self) -> Option<(&Key, &Value)> {
        if matches!(self.key.0, Value::Undef) { None } else { Some((&self.key, &self.value)) }
    }
}

#[derive(Debug, Default)]
pub struct Map {
    /// The positions of the live entries.
    table: Option<Box<HashTable<u32>>>,
    /// The last entry is live.
    entries: Vec<Entry>,
    /// Only holes come before this position.
    start: u32,
    holes: u32,
    removals: u32,
}

/// What an iterator remembers of a dict, to notice when it changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seen {
    pub len: usize,
    removals: u32,
}

impl Seen {
    /// Whether entries have been removed between the two, so that positions may have changed.
    pub const fn removed_since(self, before: Self) -> bool {
        self.removals != before.removals
    }

    /// Equal to no dict's, for an iterator that has failed.
    pub const NEVER: Self = Self { len: usize::MAX, removals: 0 };
}

fn hash_of<Q: Hash + ?Sized>(key: &Q) -> u64 {
    KeyState::default().hash_one(key)
}

/// A position as the index has it. Entries of which there are more take 160 GiB.
fn narrow(at: usize) -> u32 {
    u32::try_from(at).unwrap_or_else(|_| std::process::abort())
}

fn hash_at(entries: &[Entry], at: u32) -> u64 {
    entries.get(wide(at)).map_or(0, |entry| entry.hash)
}

/// The index of some entries, with room for more.
fn index(entries: &[Entry], capacity: usize) -> Option<Box<HashTable<u32>>> {
    if capacity <= SMALL {
        return None;
    }
    let mut table = HashTable::with_capacity(capacity);
    for (at, entry) in (0..).zip(entries) {
        if entry.live().is_some() {
            table.insert_unique(entry.hash, at, |_| 0);
        }
    }
    Some(Box::new(table))
}

impl Map {
    pub fn with_capacity(capacity: usize) -> Self {
        Self { table: index(&[], capacity), entries: Vec::with_capacity(capacity), ..Self::default() }
    }

    pub fn reserve(&mut self, additional: usize) {
        self.entries.reserve(additional);
        let entries = &self.entries;
        match &mut self.table {
            Some(table) => table.reserve(additional, |&at| hash_at(entries, at)),
            None => self.table = index(entries, entries.len().saturating_add(additional)),
        }
    }

    pub fn shrink_to_fit(&mut self) {
        let entries = &self.entries;
        if let Some(table) = &mut self.table {
            table.shrink_to_fit(|&at| hash_at(entries, at));
        }
        self.entries.shrink_to_fit();
    }

    pub const fn capacity(&self) -> usize {
        self.entries.capacity()
    }

    pub const fn len(&self) -> usize {
        self.entries.len().saturating_sub(wide(self.holes))
    }

    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub const fn seen(&self) -> Seen {
        Seen { len: self.len(), removals: self.removals }
    }

    /// All entries, unless there are holes among them.
    pub fn dense(&self) -> Option<&[Entry]> {
        (self.holes == 0).then_some(&self.entries)
    }

    fn position<Q: Hash + Equivalent<Key> + ?Sized>(&self, hash: u64, key: &Q) -> Option<usize> {
        let same = |entry: &Entry| entry.hash == hash && entry.live().is_some_and(|(other, _)| key.equivalent(other));
        let Some(table) = &self.table else { return self.entries.iter().position(same) };
        table.find(hash, |&at| self.entries.get(wide(at)).is_some_and(same)).map(|&at| wide(at))
    }

    /// The position of a key, which counts holes.
    pub fn get_index_of<Q: Hash + Equivalent<Key> + ?Sized>(&self, key: &Q) -> Option<usize> {
        if self.is_empty() { None } else { self.position(hash_of(key), key) }
    }

    pub fn get_full<Q: Hash + Equivalent<Key> + ?Sized>(&self, key: &Q) -> Option<(usize, &Key, &Value)> {
        let at = self.get_index_of(key)?;
        self.entries.get(at).map(|entry| (at, &entry.key, &entry.value))
    }

    pub fn get<Q: Hash + Equivalent<Key> + ?Sized>(&self, key: &Q) -> Option<&Value> {
        self.get_full(key).map(|(.., value)| value)
    }

    pub fn get_mut<Q: Hash + Equivalent<Key> + ?Sized>(&mut self, key: &Q) -> Option<&mut Value> {
        let at = self.get_index_of(key)?;
        self.entries.get_mut(at).map(|entry| &mut entry.value)
    }

    pub fn contains_key<Q: Hash + Equivalent<Key> + ?Sized>(&self, key: &Q) -> bool {
        self.get_index_of(key).is_some()
    }

    /// The entry at a position, if it is not a hole.
    pub fn get_index(&self, at: usize) -> Option<(&Key, &Value)> {
        self.entries.get(at).and_then(Entry::live)
    }

    /// The value at a position.
    pub fn value_at(&mut self, at: usize) -> Option<&mut Value> {
        self.entries.get_mut(at).map(|entry| &mut entry.value)
    }

    /// The first entry from a position on, and the position after it.
    pub fn next_from(&self, at: usize) -> Option<(usize, &Key, &Value)> {
        let mut at = at.max(wide(self.start));
        loop {
            let entry = self.entries.get(at)?;
            at = at.saturating_add(1);
            if let Some((key, value)) = entry.live() {
                return Some((at, key, value));
            }
        }
    }

    pub fn last(&self) -> Option<(&Key, &Value)> {
        self.entries.last().and_then(Entry::live)
    }

    /// The position of `key`, and whether it is new and its entry still to come.
    fn locate(&mut self, hash: u64, key: &Key) -> (usize, bool) {
        let next = self.entries.len();
        if self.table.is_none() {
            if let Some(at) = self.position(hash, key) {
                return (at, false);
            }
            self.table = index(&self.entries, if next < SMALL { 0 } else { next.saturating_mul(2) });
        }
        let Some(table) = &mut self.table else { return (next, true) };
        let entries = &self.entries;
        let same = |&at: &u32| entries.get(wide(at)).is_some_and(|e| e.hash == hash && key.equivalent(&e.key));
        match table.entry(hash, same, |&at| hash_at(entries, at)) {
            Slot::Occupied(slot) => (wide(*slot.get()), false),
            Slot::Vacant(slot) => {
                slot.insert(narrow(next));
                (next, true)
            }
        }
    }

    /// Sets the value of a key, and returns the one it had.
    pub fn insert(&mut self, key: Key, value: Value) -> Option<Value> {
        let hash = hash_of(&key);
        let (at, new) = self.locate(hash, &key);
        if new {
            self.entries.push(Entry { hash, key, value });
            return None;
        }
        self.entries.get_mut(at).map(|entry| std::mem::replace(&mut entry.value, value))
    }

    /// Changes the value of `key`, after setting it to `default` if there is none.
    pub fn update<T>(&mut self, key: Key, default: Value, change: impl FnOnce(&mut Value) -> T) -> T {
        let hash = hash_of(&key);
        let (at, new) = self.locate(hash, &key);
        let mut value = default;
        if !new && let Some(entry) = self.entries.get_mut(at) {
            return change(&mut entry.value);
        }
        let result = change(&mut value);
        self.entries.push(Entry { hash, key, value });
        result
    }

    pub fn remove<Q: Hash + Equivalent<Key> + ?Sized>(&mut self, key: &Q) -> Option<Value> {
        let hash = hash_of(key);
        let at = self.position(hash, key)?;
        self.forget(hash, at);
        self.vacate(at).map(|(_, value)| value)
    }

    pub fn pop(&mut self) -> Option<(Key, Value)> {
        let at = self.entries.len().checked_sub(1)?;
        let hash = self.entries.get(at)?.hash;
        self.forget(hash, at);
        self.vacate(at)
    }

    /// Removes a position from the index.
    fn forget(&mut self, hash: u64, at: usize) {
        if let Some(table) = &mut self.table
            && let Ok(slot) = table.find_entry(hash, |&other| wide(other) == at)
        {
            slot.remove();
        }
    }

    /// Takes an entry that the table no longer refers to.
    fn vacate(&mut self, at: usize) -> Option<(Key, Value)> {
        let entry = self.entries.get_mut(at)?;
        let key = std::mem::replace(&mut entry.key, Key(Value::Undef));
        let value = std::mem::replace(&mut entry.value, Value::None);
        self.holes = self.holes.saturating_add(1);
        self.removals = self.removals.wrapping_add(1);
        while self.entries.pop_if(|entry| entry.live().is_none()).is_some() {
            self.holes = self.holes.saturating_sub(1);
        }
        while self.entries.get(wide(self.start)).is_some_and(|entry| entry.live().is_none()) {
            self.start = self.start.saturating_add(1);
        }
        self.start = self.start.min(narrow(self.entries.len()));
        if self.holes > FEW && wide(self.holes) > self.len() {
            self.close_holes();
        }
        Some((key, value))
    }

    fn close_holes(&mut self) {
        self.entries.retain(|entry| entry.live().is_some());
        (self.start, self.holes) = (0, 0);
        self.table = index(&self.entries, self.entries.len().saturating_mul(2));
    }

    /// Keeps the entries whose value passes `keep`.
    pub fn retain(&mut self, keep: impl Fn(&Value) -> bool) {
        self.entries.retain(|entry| entry.live().is_some_and(|(_, value)| keep(value)));
        self.removals = self.removals.wrapping_add(1);
        self.close_holes();
    }

    pub fn clear(&mut self) {
        *self = Self { removals: self.removals.wrapping_add(1), ..Self::default() };
    }

    pub fn iter(&self) -> Iter<'_> {
        Iter { entries: self.entries.iter(), left: self.len() }
    }

    pub fn keys(&self) -> impl ExactSizeIterator<Item = &Key> + DoubleEndedIterator {
        self.iter().map(|(key, _)| key)
    }

    pub fn values(&self) -> impl ExactSizeIterator<Item = &Value> {
        self.iter().map(|(_, value)| value)
    }
}

/// A copy has no holes, as in `CPython`.
impl Clone for Map {
    fn clone(&self) -> Self {
        let mut copy = Self { table: self.table.clone(), entries: self.entries.clone(), ..Self::default() };
        if self.holes > 0 {
            copy.close_holes();
        }
        copy
    }
}

pub struct Iter<'a> {
    entries: std::slice::Iter<'a, Entry>,
    left: usize,
}

impl<'a> Iterator for Iter<'a> {
    type Item = (&'a Key, &'a Value);

    fn next(&mut self) -> Option<Self::Item> {
        let item = self.entries.find_map(Entry::live)?;
        self.left = self.left.saturating_sub(1);
        Some(item)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl ExactSizeIterator for Iter<'_> {}

impl DoubleEndedIterator for Iter<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        let item = self.entries.by_ref().rev().find_map(Entry::live)?;
        self.left = self.left.saturating_sub(1);
        Some(item)
    }
}

impl<'a> IntoIterator for &'a Map {
    type Item = (&'a Key, &'a Value);
    type IntoIter = Iter<'a>;

    fn into_iter(self) -> Iter<'a> {
        self.iter()
    }
}

impl Extend<(Key, Value)> for Map {
    fn extend<T: IntoIterator<Item = (Key, Value)>>(&mut self, pairs: T) {
        let pairs = pairs.into_iter();
        self.reserve(if self.is_empty() { pairs.size_hint().0 } else { 0 });
        for (key, value) in pairs {
            self.insert(key, value);
        }
    }
}

impl FromIterator<(Key, Value)> for Map {
    fn from_iter<T: IntoIterator<Item = (Key, Value)>>(pairs: T) -> Self {
        let mut map = Self::default();
        map.extend(pairs);
        map
    }
}
