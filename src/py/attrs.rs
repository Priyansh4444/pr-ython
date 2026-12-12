//! Attribute storage for classes and instances, and the caches that find attributes in it.
//!
//! Nearly every object has a handful of attributes, read through names the program spells out.
//! Within a source file, repeated identifiers share storage. Hints can compare pointers on a
//! hit, while the general lookup also accepts names built at runtime or in another file.

use super::value::{ClassObj, Hasher64, Value};
use indexmap::IndexSet;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Beyond this many attributes a hash index finds them.
const SCANNED: usize = 16;

/// Attributes in the order they were first assigned.
#[derive(Debug, Default)]
pub struct AttrMap {
    entries: Vec<(Rc<str>, Value)>,
    // Only wide objects pay for the index. Its insertion order mirrors entries.
    index: Option<Box<IndexSet<Rc<str>, Hasher64>>>,
}

impl AttrMap {
    pub fn with_capacity(capacity: usize) -> Self {
        // The previous constructor can be an outlier, especially with dynamic setattr.
        Self { entries: Vec::with_capacity(capacity.min(SCANNED)), index: None }
    }

    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    fn position(&self, name: &str) -> Option<usize> {
        if let Some(index) = &self.index {
            return index.get_index_of(name);
        }
        self.entries.iter().position(|(key, _)| std::ptr::eq(&raw const **key, name) || **key == *name)
    }

    pub fn get(&self, name: &str) -> Option<&Value> {
        self.at(self.position(name)?)
    }

    fn at(&self, position: usize) -> Option<&Value> {
        self.entries.get(position).map(|(_, value)| value)
    }

    pub fn contains_key(&self, name: &str) -> bool {
        self.position(name).is_some()
    }

    pub fn insert(&mut self, name: &Rc<str>, value: Value) -> usize {
        if let Some(position) = self.position(name)
            && let Some((_, slot)) = self.entries.get_mut(position)
        {
            *slot = value;
            return position;
        }
        let position = self.entries.len();
        if let Some(index) = &mut self.index {
            index.insert(name.clone());
        }
        self.entries.push((name.clone(), value));
        if self.index.is_none() && self.entries.len() > SCANNED {
            self.reindex();
        }
        position
    }

    /// Removes an attribute, keeping the others in order.
    pub fn remove(&mut self, name: &str) {
        if let Some(position) = self.position(name) {
            self.entries.remove(position);
            if let Some(index) = &mut self.index {
                index.shift_remove_index(position);
            }
        }
    }

    fn reindex(&mut self) {
        let index = self.keys().cloned().collect();
        self.index = Some(Box::new(index));
    }

    pub fn keys(&self) -> impl Iterator<Item = &Rc<str>> {
        self.entries.iter().map(|(name, _)| name)
    }

    pub fn values(&self) -> impl Iterator<Item = &Value> {
        self.entries.iter().map(|(_, value)| value)
    }

    /// Like `get`, trying the place `name` had in the last object this expression read.
    pub fn get_hinted(&self, name: &AttrName) -> Option<&Value> {
        if let Some((key, value)) = self.entries.get(name.place.get())
            && name.matches(key)
        {
            return Some(value);
        }
        let position = self.position(&name.id)?;
        name.place.set(position);
        self.at(position)
    }

    /// Like `insert`, trying the place `name` had in the last object this expression wrote.
    pub fn insert_hinted(&mut self, name: &AttrName, value: Value) {
        if let Some((key, slot)) = self.entries.get_mut(name.place.get())
            && name.matches(key)
        {
            *slot = value;
            return;
        }
        name.place.set(self.insert(&name.id, value));
    }
}

/// Creating an unrelated class cannot invalidate an existing lookup. Adding or removing
/// a name on a base can affect all its subclasses. Replacing a value moves nothing.
static CLASS_IDS: AtomicU64 = AtomicU64::new(1);
static SHAPES: AtomicU64 = AtomicU64::new(1);

pub fn next_class_id() -> u64 {
    CLASS_IDS.fetch_add(1, Ordering::Relaxed)
}

/// Where a name was found in a class: which class of its resolution order, and which attribute.
#[derive(Debug, Clone, Copy, Default)]
pub struct Found {
    class: u64,
    shape: u64,
    place: Option<(u32, u32)>,
}

/// An attribute name in the program, with what the expression last found under it.
#[derive(Debug)]
pub struct AttrName {
    pub id: Rc<str>,
    found: Cell<Found>,
    place: Cell<usize>,
}

impl AttrName {
    fn matches(&self, key: &Rc<str>) -> bool {
        Rc::ptr_eq(key, &self.id) || key == &self.id
    }

    pub const fn new(id: Rc<str>) -> Self {
        Self { id, found: Cell::new(Found { class: 0, shape: 0, place: None }), place: Cell::new(0) }
    }
}

impl ClassObj {
    /// Look up a name in the class and its bases.
    pub fn lookup(&self, name: &str) -> Option<Value> {
        let (class, attribute) = self.find(name)?;
        self.found_at(class, attribute)
    }

    fn find(&self, name: &str) -> Option<(usize, usize)> {
        std::iter::once(self)
            .chain(self.mro.iter().map(Rc::as_ref))
            .enumerate()
            .find_map(|(class, object)| Some((class, object.dict.borrow().position(name)?)))
    }

    fn found_at(&self, class: usize, attribute: usize) -> Option<Value> {
        let class = match class.checked_sub(1) {
            None => self,
            Some(base) => self.mro.get(base)?,
        };
        class.dict.borrow().at(attribute).cloned()
    }

    /// `lookup` through a cache.
    pub fn lookup_cached(&self, name: &str, cache: &Cell<Found>) -> Option<Value> {
        let found = cache.get();
        let shape = SHAPES.load(Ordering::Relaxed);
        let place = if found.class == self.id && found.shape == shape {
            found.place
        } else {
            let place = match self.find(name) {
                None => None,
                Some((class, attribute)) => Some((u32::try_from(class).ok()?, u32::try_from(attribute).ok()?)),
            };
            cache.set(Found { class: self.id, shape, place });
            place
        };
        let (class, attribute) = place?;
        self.found_at(usize::try_from(class).ok()?, usize::try_from(attribute).ok()?)
    }

    pub fn lookup_name(&self, name: &AttrName) -> Option<Value> {
        self.lookup_cached(&name.id, &name.found)
    }

    pub fn set(&self, name: &Rc<str>, value: Value) {
        let mut dict = self.dict.borrow_mut();
        let before = dict.len();
        dict.insert(name, value);
        if dict.len() != before {
            SHAPES.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn remove(&self, name: &str) {
        self.dict.borrow_mut().remove(name);
        SHAPES.fetch_add(1, Ordering::Relaxed);
    }
}
