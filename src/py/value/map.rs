//! The hash table of a Python dict: entries in insertion order, and an index to find them by. Most
//! dicts are records of a few keys, which take no index: comparing so few keys is as fast.

use super::super::shared::wide;
use super::hash::{Query, Slot, narrow};
use super::{Key, KeyRef, Value};

/// Holes that are never worth closing.
const FEW: u32 = 32;
/// The most entries, with holes, that a dict without an index has.
const SMALL: usize = 8;

#[derive(Clone, Debug)]
pub struct Entry {
    /// [`Value::Undef`] in a hole, which is what a removed entry leaves behind. Others keep their
    /// position, so removing takes no longer in a large dict than in a small one.
    key: Key,
    value: Value,
}

impl Entry {
    #[inline]
    pub const fn live(&self) -> Option<(&Key, &Value)> {
        if matches!(self.key.0, Value::Undef) { None } else { Some((&self.key, &self.value)) }
    }
}

#[derive(Debug, Default)]
pub struct Map {
    /// Nothing while there are few entries.
    index: Index,
    /// The last entry is live.
    entries: Vec<Entry>,
    /// Only holes come before this position.
    start: u32,
    holes: u32,
    removals: u32,
}

/// The positions of the live entries by their hashes, each in the first free slot from the one its
/// hash leads to. Some slots are always free. It has the hashes itself, so looking for a key that
/// is not there, adding it and growing read no entries.
#[derive(Clone, Debug, Default)]
struct Index {
    slots: Box<[Slot]>,
    /// How many more slots to use before making it larger.
    room: u32,
}

impl Index {
    /// An empty index with room for `count` entries.
    fn with_room(count: usize) -> Self {
        let size = count.saturating_mul(3).div_ceil(2).saturating_add(1).next_power_of_two().max(16);
        Self { slots: Slot::empty(size), room: narrow(size.saturating_mul(2) / 3) }
    }

    /// The slot and position of the entry with this hash that is the `same`, or else the free slot
    /// where its place would be.
    #[inline]
    fn find(&self, hash: u32, same: impl Fn(usize) -> bool) -> Result<(usize, usize), usize> {
        let mask = self.slots.len().wrapping_sub(1);
        let mut at = wide(hash) & mask;
        while let Some(slot) = self.slots.get(at) {
            if slot.hash == hash
                && let Some(position) = slot.position()
                && same(position)
            {
                return Ok((at, position));
            }
            if slot.at == Slot::FREE {
                break;
            }
            at = at.wrapping_add(1) & mask;
        }
        Err(at)
    }

    #[inline]
    fn set(&mut self, at: usize, hash: u32, position: usize) {
        if let Some(slot) = self.slots.get_mut(at) {
            *slot = Slot { hash, at: narrow(position) };
        }
        self.room = self.room.saturating_sub(1);
    }

    /// Adds an entry that is not there yet.
    fn add(&mut self, hash: u32, position: usize) {
        if let Err(at) = self.find(hash, |_| false) {
            self.set(at, hash, position);
        }
    }

    /// A slot's entry is gone. If no search goes on behind the slot, it is free again, and so are
    /// those before it that are only there to be passed.
    #[inline]
    fn forget(&mut self, at: usize) {
        let mask = self.slots.len().wrapping_sub(1);
        let last = self.slots.get(at.wrapping_add(1) & mask).is_some_and(|next| next.at == Slot::FREE);
        let mut at = at;
        while let Some(slot) = self.slots.get_mut(at) {
            if !last {
                return slot.vacate();
            }
            slot.at = Slot::FREE;
            self.room = self.room.saturating_add(1);
            at = at.wrapping_sub(1) & mask;
            if self.slots.get(at).is_none_or(|slot| slot.vacant().is_none()) {
                return;
            }
        }
    }

    /// Makes room for `count` entries in all, and gives the present ones the positions that `moved`
    /// says they have now.
    #[cold]
    fn resize(&mut self, count: usize, moved: impl Fn(usize) -> usize) {
        let old = std::mem::replace(self, Self::with_room(count));
        for slot in &old.slots {
            if let Some(position) = slot.position() {
                self.add(slot.hash, moved(position));
            }
        }
    }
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

/// The index of some entries, with room for `count`.
fn index(entries: &[Entry], count: usize) -> Index {
    if count <= SMALL {
        return Index::default();
    }
    let mut index = Index::with_room(count);
    for (at, entry) in entries.iter().enumerate() {
        if let Some((key, _)) = entry.live() {
            index.add(key.spot(), at);
        }
    }
    index
}

impl Map {
    pub fn with_capacity(capacity: usize) -> Self {
        Self { index: index(&[], capacity), entries: Vec::with_capacity(capacity), ..Self::default() }
    }

    const fn indexed(&self) -> bool {
        !self.index.slots.is_empty()
    }

    pub fn reserve(&mut self, additional: usize) {
        self.entries.reserve(additional);
        let count = self.len().saturating_add(additional);
        if !self.indexed() {
            self.index = index(&self.entries, count);
        } else if additional > wide(self.index.room) {
            self.index.resize(count, |at| at);
        }
    }

    pub fn shrink_to_fit(&mut self) {
        let count = self.len();
        if self.indexed() {
            self.index.resize(count, |at| at);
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

    /// Looks for a key among the entries of a dict without an index.
    #[inline]
    fn scan<Q: Query + ?Sized>(&self, key: &Q) -> Option<usize> {
        if key.plain() {
            return self.entries.iter().position(|entry| key.equivalent(&entry.key));
        }
        let hash = key.hash();
        self.entries.iter().position(|entry| entry.key.hash() == hash && key.equivalent(&entry.key))
    }

    #[inline]
    fn find<Q: Query + ?Sized>(&self, hash: u32, key: &Q) -> Result<(usize, usize), usize> {
        self.index.find(hash, |at| self.entries.get(at).is_some_and(|entry| key.equivalent(&entry.key)))
    }

    /// The position of a key, which counts holes.
    #[inline]
    pub fn get_index_of<Q: Query + ?Sized>(&self, key: &Q) -> Option<usize> {
        if self.indexed() { self.find(key.spot(), key).ok().map(|(_, at)| at) } else { self.scan(key) }
    }

    pub fn get_full<Q: Query + ?Sized>(&self, key: &Q) -> Option<(usize, &Key, &Value)> {
        let at = self.get_index_of(key)?;
        self.entries.get(at).map(|entry| (at, &entry.key, &entry.value))
    }

    pub fn get<Q: Query + ?Sized>(&self, key: &Q) -> Option<&Value> {
        self.get_full(key).map(|(.., value)| value)
    }

    pub fn get_mut<Q: Query + ?Sized>(&mut self, key: &Q) -> Option<&mut Value> {
        let at = self.get_index_of(key)?;
        self.value_at(at)
    }

    pub fn contains_key<Q: Query + ?Sized>(&self, key: &Q) -> bool {
        self.get_index_of(key).is_some()
    }

    /// The entry at a position, if it is not a hole.
    pub fn get_index(&self, at: usize) -> Option<(&Key, &Value)> {
        self.entries.get(at).and_then(Entry::live)
    }

    /// The value of the entry at a position, unless that was removed.
    pub fn value_at(&mut self, at: usize) -> Option<&mut Value> {
        self.entries.get_mut(at).filter(|entry| entry.live().is_some()).map(|entry| &mut entry.value)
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

    /// The last entry before this position, and where it is.
    pub fn next_back_from(&self, end: usize) -> Option<(usize, &Key, &Value)> {
        let before = self.entries.get(..end.min(self.entries.len()))?;
        let live = |(at, entry)| Entry::live(entry).map(|(key, value)| (at, key, value));
        before.iter().enumerate().rev().find_map(live)
    }

    pub fn last(&self) -> Option<(&Key, &Value)> {
        self.entries.last().and_then(Entry::live)
    }

    /// The position of `key`, or nothing after adding it to the index as the next entry.
    #[inline]
    fn locate<Q: Query + ?Sized>(&mut self, key: &Q) -> Option<usize> {
        let next = self.entries.len();
        if !self.indexed() {
            if let Some(at) = self.scan(key) {
                return Some(at);
            }
            if next < SMALL {
                return None;
            }
            self.index = index(&self.entries, SMALL.saturating_mul(2));
        }
        let hash = key.spot();
        match self.find(hash, key) {
            Ok((_, at)) => return Some(at),
            // Holes cost nothing until the entries would have to move anyway.
            Err(_) if next == self.entries.capacity() && self.holes > FEW && wide(self.holes) > next / 4 => {
                self.close_holes();
                self.index.add(hash, self.entries.len());
            }
            Err(slot) if self.index.room > 0 => self.index.set(slot, hash, next),
            Err(_) => {
                self.index.resize(self.len().saturating_mul(2), |at| at);
                self.index.add(hash, next);
            }
        }
        None
    }

    /// Sets the value of a key, and returns the one it had.
    #[inline]
    pub fn insert(&mut self, key: Key, value: Value) -> Option<Value> {
        let Some(at) = self.locate(&key) else {
            self.entries.push(Entry { key, value });
            return None;
        };
        self.value_at(at).map(|old| std::mem::replace(old, value))
    }

    /// Appends a key that the caller has already proven is not present in this small unindexed
    /// map. Falls back to [`Self::insert`] if the map is indexed or full for inline scanning.
    #[inline]
    pub fn push_unique_small(&mut self, key: Key, value: Value) {
        if !self.indexed() && self.entries.len() < SMALL {
            self.entries.push(Entry { key, value });
        } else {
            self.insert(key, value);
        }
    }

    /// Adds an entry for a key that is not there yet, which `own` makes. Otherwise gives the position
    /// of the key and the value back.
    #[inline]
    pub fn add<Q: Query + ?Sized>(
        &mut self,
        key: &Q,
        own: impl FnOnce() -> Key,
        value: Value,
    ) -> Result<(), (usize, Value)> {
        if let Some(at) = self.locate(key) {
            return Err((at, value));
        }
        self.entries.push(Entry { key: own(), value });
        Ok(())
    }

    /// Sets the value of an integer or a string, which is copied if it is new.
    #[inline]
    pub fn set(&mut self, key: &KeyRef<'_>, value: Value) {
        let Some(at) = self.locate(key) else {
            return self.entries.push(Entry { key: Key(key.0.clone()), value });
        };
        if let Some(old) = self.value_at(at) {
            *old = value;
        }
    }

    /// Changes the value of `key`, after setting it to `default` if there is none.
    pub fn update<T>(&mut self, key: Key, default: Value, change: impl FnOnce(&mut Value) -> T) -> T {
        let place = self.locate(&key);
        let mut value = default;
        if let Some(value) = place.and_then(|at| self.value_at(at)) {
            return change(value);
        }
        let result = change(&mut value);
        self.entries.push(Entry { key, value });
        result
    }

    #[inline]
    pub fn remove<Q: Query + ?Sized>(&mut self, key: &Q) -> Option<Value> {
        let at = if self.indexed() {
            let (slot, at) = self.find(key.spot(), key).ok()?;
            self.index.forget(slot);
            at
        } else {
            self.scan(key)?
        };
        self.vacate(at).map(|(_, value)| value)
    }

    pub fn pop(&mut self) -> Option<(Key, Value)> {
        self.take_at(self.entries.len().checked_sub(1)?)
    }

    pub fn pop_first(&mut self) -> Option<(Key, Value)> {
        let (next, ..) = self.next_from(0)?;
        self.take_at(next.checked_sub(1)?)
    }

    #[inline]
    fn take_at(&mut self, at: usize) -> Option<(Key, Value)> {
        if self.indexed() {
            let hash = self.entries.get(at)?.key.spot();
            if let Ok((slot, _)) = self.index.find(hash, |other| other == at) {
                self.index.forget(slot);
            }
        }
        self.vacate(at)
    }

    /// Takes an entry that the index no longer refers to.
    #[inline]
    fn vacate(&mut self, at: usize) -> Option<(Key, Value)> {
        self.removals = self.removals.wrapping_add(1);
        if at.saturating_add(1) == self.entries.len() {
            let entry = self.entries.pop()?;
            while self.entries.pop_if(|entry| entry.live().is_none()).is_some() {
                self.holes = self.holes.saturating_sub(1);
            }
            self.start = self.start.min(narrow(self.entries.len()));
            return Some((entry.key, entry.value));
        }
        let entry = self.entries.get_mut(at)?;
        let entry = std::mem::replace(entry, Entry { key: Key(Value::Undef), value: Value::None });
        self.holes = self.holes.saturating_add(1);
        if at == wide(self.start) {
            while self.entries.get(wide(self.start)).is_some_and(|entry| entry.live().is_none()) {
                self.start = self.start.saturating_add(1);
            }
        }
        Some((entry.key, entry.value))
    }

    #[cold]
    fn close_holes(&mut self) {
        if self.indexed() {
            let mut holes = 0u32;
            let before = |entry: &Entry| {
                holes = holes.saturating_add(u32::from(entry.live().is_none()));
                holes
            };
            let holes: Vec<_> = self.entries.iter().map(before).collect();
            let count = self.len().saturating_mul(2);
            self.index.resize(count, |at| at.saturating_sub(holes.get(at).map_or(0, |count| wide(*count))));
        }
        self.entries.retain(|entry| entry.live().is_some());
        (self.start, self.holes) = (0, 0);
    }

    /// Keeps the entries whose value passes `keep`.
    pub fn retain(&mut self, keep: impl Fn(&Value) -> bool) {
        self.entries.retain(|entry| entry.live().is_some_and(|(_, value)| keep(value)));
        self.removals = self.removals.wrapping_add(1);
        (self.start, self.holes) = (0, 0);
        self.index = index(&self.entries, self.entries.len().saturating_mul(2));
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
        let mut copy =
            Self { index: self.index.clone(), entries: self.entries.clone(), holes: self.holes, ..Self::default() };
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
