//! Attribute storage for classes and instances, and the caches that find attributes in it.
//!
//! Nearly every object has a handful of attributes, read through names the program spells out.
//! Equal names that came through `intern` share storage, which those of the program and of every
//! attribute here did: such names are compared by pointer alone. Only names built at runtime to
//! read an attribute are compared as text.

use super::keys::Identity;
use super::shared::Text;
use super::value::{ClassObj, Hasher64, Instance, Value};
use indexmap::IndexSet;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::mem::Discriminant;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

thread_local! {
    static NAMES: RefCell<HashSet<Text, Hasher64>> = RefCell::default();
}

/// The one copy of `name` that the program and all attributes share.
pub fn intern(name: &str) -> Text {
    NAMES.with_borrow_mut(|names| {
        if let Some(name) = names.get(name) {
            return name.clone();
        }
        let name: Text = Text::from(name);
        names.insert(name.clone());
        name
    })
}

/// `name` for the rest of the run, as the stack of running functions needs it.
pub fn label(name: &str) -> &'static str {
    thread_local!(static LABELS: RefCell<HashSet<&'static str, Hasher64>> = RefCell::default());
    LABELS.with_borrow_mut(|labels| {
        if let Some(label) = labels.get(name) {
            return *label;
        }
        let label = &*Box::leak(Box::from(name));
        labels.insert(label);
        label
    })
}

/// Beyond this many attributes a hash index finds them.
const SCANNED: usize = 16;

/// The attribute names the parser gives an object's `__dict__` and what `vars` returns where the
/// program only looks at them for a moment.
pub const DICT_SNAPSHOT: &str = "__dict__ for reading";
pub const VARS_SNAPSHOT: &str = "vars for reading";
/// `__members__` of an enumeration in the same way.
pub const MEMBERS_SNAPSHOT: &str = "__members__ for reading";

pub fn is_snapshot(name: &str) -> bool {
    matches!(name, DICT_SNAPSHOT | VARS_SNAPSHOT)
}

/// Attributes in the order they were first assigned.
#[derive(Debug, Default)]
pub struct AttrMap {
    entries: Vec<(Text, Value)>,
    rest: Option<Box<Rest>>,
}

/// What few objects need.
#[derive(Debug, Default)]
struct Rest {
    /// Finds the attributes of wide objects. Its insertion order mirrors the entries.
    index: Option<IndexSet<Text, Hasher64>>,
    identity: Option<Identity>,
}

impl AttrMap {
    pub fn with_capacity(capacity: usize) -> Self {
        // The previous constructor can be an outlier, especially with dynamic setattr.
        Self { entries: Vec::with_capacity(capacity.min(SCANNED)), rest: None }
    }

    #[inline]
    fn index(&self) -> Option<&IndexSet<Text, Hasher64>> {
        self.rest.as_ref()?.index.as_ref()
    }

    fn index_mut(&mut self) -> Option<&mut IndexSet<Text, Hasher64>> {
        self.rest.as_mut()?.index.as_mut()
    }

    /// What the object is as a key, if its class has a say in that.
    pub fn identity(&self) -> Option<Identity> {
        self.rest.as_ref()?.identity
    }

    pub fn identify(&mut self, identity: Identity) {
        self.rest.get_or_insert_default().identity = Some(identity);
    }

    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    fn position(&self, name: &str) -> Option<usize> {
        if let Some(index) = self.index() {
            return index.get_index_of(name);
        }
        self.entries.iter().position(|(key, _)| std::ptr::eq(&raw const **key, name) || **key == *name)
    }

    pub fn get(&self, name: &str) -> Option<&Value> {
        self.at(self.position(name)?)
    }

    /// `position` for a name the program spells out.
    fn place(&self, name: &AttrName) -> Option<usize> {
        if let Some(index) = self.index() {
            return index.get_index_of(&name.id);
        }
        self.keys().position(|key| Text::ptr_eq(key, &name.id))
    }

    pub fn get_named(&self, name: &AttrName) -> Option<&Value> {
        self.at(self.place(name)?)
    }

    fn at(&self, position: usize) -> Option<&Value> {
        self.entries.get(position).map(|(_, value)| value)
    }

    pub fn contains_key(&self, name: &str) -> bool {
        self.position(name).is_some()
    }

    /// Assigns an attribute, whose name must come from `intern`.
    pub fn insert(&mut self, name: &Text, value: Value) -> usize {
        self.put(self.position(name), name, value)
    }

    /// Adds an attribute that is known not to be there yet.
    pub fn append(&mut self, name: &Text, value: Value) {
        self.put(None, name, value);
    }

    fn put(&mut self, position: Option<usize>, name: &Text, value: Value) -> usize {
        if let Some(position) = position
            && let Some((_, slot)) = self.entries.get_mut(position)
        {
            *slot = value;
            return position;
        }
        let position = self.entries.len();
        if let Some(index) = self.index_mut() {
            index.insert(name.clone());
        }
        self.entries.push((name.clone(), value));
        if self.index().is_none() && self.entries.len() > SCANNED {
            self.reindex();
        }
        position
    }

    /// Removes an attribute, keeping the others in order.
    pub fn remove(&mut self, name: &str) {
        if let Some(position) = self.position(name) {
            self.entries.remove(position);
            if let Some(index) = self.index_mut() {
                index.shift_remove_index(position);
            }
        }
    }

    /// Assigns every attribute that `other` has.
    pub fn update(&mut self, other: &Self) {
        for (name, value) in &other.entries {
            self.insert(name, value.clone());
        }
    }

    fn reindex(&mut self) {
        let index = self.keys().cloned().collect();
        self.rest.get_or_insert_default().index = Some(index);
    }

    pub fn keys(&self) -> impl Iterator<Item = &Text> {
        self.entries.iter().map(|(name, _)| name)
    }

    pub fn values(&self) -> impl Iterator<Item = &Value> {
        self.entries.iter().map(|(_, value)| value)
    }

    /// Like `get`, trying the place `name` had in the last object this expression read.
    pub fn get_hinted(&self, name: &AttrName) -> Option<&Value> {
        if let Some((key, value)) = self.entries.get(name.place.get())
            && Text::ptr_eq(key, &name.id)
        {
            return Some(value);
        }
        let position = self.place(name)?;
        name.place.set(position);
        self.at(position)
    }

    /// Like `insert`, trying the place `name` had in the last object this expression wrote.
    pub fn insert_hinted(&mut self, name: &AttrName, value: Value) {
        if let Some((key, slot)) = self.entries.get_mut(name.place.get())
            && Text::ptr_eq(key, &name.id)
        {
            *slot = value;
            return;
        }
        name.place.set(self.put(self.place(name), &name.id, value));
    }
}

/// Creating an unrelated class cannot invalidate an existing lookup. Adding or removing
/// a name on a base can affect all its subclasses. Replacing a value moves nothing.
static CLASS_IDS: AtomicU64 = AtomicU64::new(1);
static SHAPES: AtomicU64 = AtomicU64::new(1);
/// Whether a class may have gained a method after its definition. Instances made before that
/// may have had an attribute of the same name already.
static LATE_METHODS: AtomicBool = AtomicBool::new(false);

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

/// The methods of lists, deques, dicts, sets and strings that programs call most.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quick {
    Append,
    AppendLeft,
    Add,
    Pop,
    PopItem,
    PopLeft,
    Get,
    Discard,
    Remove,
    Lower,
    Upper,
    Strip,
    StartsWith,
    EndsWith,
    Find,
    RFind,
    Index,
    RIndex,
    Count,
}

impl Quick {
    fn of(name: &str) -> Option<Self> {
        Some(match name {
            "append" => Self::Append,
            "appendleft" => Self::AppendLeft,
            "add" => Self::Add,
            "pop" => Self::Pop,
            "popitem" => Self::PopItem,
            "popleft" => Self::PopLeft,
            "get" => Self::Get,
            "discard" => Self::Discard,
            "remove" => Self::Remove,
            "lower" => Self::Lower,
            "upper" => Self::Upper,
            "strip" => Self::Strip,
            "startswith" => Self::StartsWith,
            "endswith" => Self::EndsWith,
            "find" => Self::Find,
            "rfind" => Self::RFind,
            "index" => Self::Index,
            "rindex" => Self::RIndex,
            "count" => Self::Count,
            _ => return None,
        })
    }
}

/// An attribute name in the program, with what the expression last found under it.
#[derive(Debug)]
pub struct AttrName {
    pub id: Text,
    /// Whether it looks like `__this__`.
    pub special: bool,
    pub quick: Option<Quick>,
    found: Cell<Found>,
    place: Cell<usize>,
    /// The last built-in type that turned out to have a method of this name.
    pub had_by: Cell<Option<Discriminant<Value>>>,
    /// A module and the full name of the function it has under this name.
    function: Cell<(&'static str, &'static str)>,
}

impl Found {
    pub const NONE: Self = Self { class: 0, shape: 0, place: None };
}

impl AttrName {
    /// The name must come from `intern`.
    pub fn new(id: Text) -> Self {
        let (special, quick) = (is_special(&id), Quick::of(&id));
        let (found, place, had_by) = (Cell::default(), Cell::new(0), Cell::new(None));
        Self { id, special, quick, found, place, had_by, function: Cell::default() }
    }

    /// The full name of the function that `module` has under this name.
    pub fn function_of(&self, module: &'static str) -> Option<&'static str> {
        let (known, function) = self.function.get();
        if std::ptr::eq(known, module) {
            return Some(function);
        }
        let function = super::modules::function_name(module, &self.id)?;
        self.function.set((module, function));
        Some(function)
    }
}

pub fn is_special(name: &str) -> bool {
    name.starts_with("__") && name.ends_with("__")
}

impl Instance {
    /// Whether an attribute of the instance hides the method `name` of its class.
    pub fn hides(&self, name: &AttrName) -> bool {
        (self.class.hidden_methods.get() || LATE_METHODS.load(Ordering::Relaxed)) && self.owns(name)
    }

    /// `look` at an attribute of the instance that no property of its class can stand in for.
    pub fn peek<T>(&self, name: &AttrName, look: impl FnOnce(&Value) -> Option<T>) -> Option<T> {
        if self.class.has_name(name) { None } else { look(self.dict.borrow().get_hinted(name)?) }
    }

    /// Assigns an attribute that the class has nothing of the same name for, or leaves `value`. The
    /// instance may have been found through an attribute of its own, which is still being read.
    pub fn write(&self, name: &AttrName, value: &mut Value) -> Option<()> {
        if name.special || self.class.has_name(name) || !self.class.takes(&name.id) {
            return None;
        }
        let mut attributes = self.dict.try_borrow_mut().ok()?;
        attributes.insert_hinted(name, std::mem::replace(value, Value::Undef));
        Some(())
    }

    /// Changes an attribute of the instance that the class has nothing of the same name for.
    pub fn amend<T>(&self, name: &AttrName, change: impl FnOnce(&mut Value) -> T) -> Option<T> {
        if name.special || self.class.has_name(name) || !self.class.takes(&name.id) {
            return None;
        }
        let mut attributes = self.dict.try_borrow_mut().ok()?;
        let place = attributes.place(name)?;
        attributes.entries.get_mut(place).map(|(_, value)| change(value))
    }

    pub fn owns(&self, name: &AttrName) -> bool {
        self.dict.borrow().place(name).is_some()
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
        self.peek_at(class, attribute, |value| Some(value.clone()))
    }

    fn peek_at<T>(&self, class: usize, attribute: usize, look: impl FnOnce(&Value) -> Option<T>) -> Option<T> {
        let class = match class.checked_sub(1) {
            None => self,
            Some(base) => self.mro.get(base)?,
        };
        look(class.dict.borrow().at(attribute)?)
    }

    /// `look` at what the class or one of its bases has under `name`.
    pub fn peek<T>(&self, name: &AttrName, look: impl FnOnce(&Value) -> Option<T>) -> Option<T> {
        self.peek_found(name, look).flatten()
    }

    /// `look` at what the class or one of its bases has under `name`, or `None` when absent.
    #[inline]
    pub fn peek_found<T>(&self, name: &AttrName, look: impl FnOnce(&Value) -> T) -> Option<T> {
        let (class, attribute) = self.find_cached(&name.id, &name.found)?;
        let class = match usize::try_from(class).ok()?.checked_sub(1) {
            None => self,
            Some(base) => self.mro.get(base)?,
        };
        Some(look(class.dict.borrow().at(usize::try_from(attribute).ok()?)?))
    }

    /// `lookup` through a cache.
    pub fn lookup_cached(&self, name: &str, cache: &Cell<Found>) -> Option<Value> {
        let (class, attribute) = self.find_cached(name, cache)?;
        self.found_at(usize::try_from(class).ok()?, usize::try_from(attribute).ok()?)
    }

    fn find_cached(&self, name: &str, cache: &Cell<Found>) -> Option<(u32, u32)> {
        let found = cache.get();
        let shape = SHAPES.load(Ordering::Relaxed);
        if found.class == self.id && found.shape == shape {
            return found.place;
        }
        let place = match self.find(name) {
            None => None,
            Some((class, attribute)) => Some((u32::try_from(class).ok()?, u32::try_from(attribute).ok()?)),
        };
        cache.set(Found { class: self.id, shape, place });
        place
    }

    pub fn lookup_name(&self, name: &AttrName) -> Option<Value> {
        self.lookup_cached(&name.id, &name.found)
    }

    /// Whether the class or one of its bases has the attribute.
    pub fn has_name(&self, name: &AttrName) -> bool {
        self.find_cached(&name.id, &name.found).is_some()
    }

    fn find_special(&self, name: &'static str) -> Option<(u32, u32)> {
        let letter = name.as_bytes().get(2).copied().map_or(0, usize::from);
        let cache = self.specials.get(name.len().wrapping_add(letter) & 3)?;
        let (cached, found) = cache.get();
        let found = Cell::new(if std::ptr::eq(cached, name) { found } else { Found::NONE });
        let place = self.find_cached(name, &found);
        cache.set((name, found.get()));
        place
    }

    /// Looks up a special method the interpreter itself calls.
    pub fn lookup_special(&self, name: &'static str) -> Option<Value> {
        let (class, attribute) = self.find_special(name)?;
        self.found_at(usize::try_from(class).ok()?, usize::try_from(attribute).ok()?)
    }

    pub fn has_special(&self, name: &'static str) -> bool {
        self.find_special(name).is_some()
    }

    /// Whether an instance may be given this attribute.
    #[inline]
    pub fn takes(&self, name: &Text) -> bool {
        !self.frozen.get() && self.slots.get().is_none_or(|slots| slots.contains(name))
    }

    pub fn set(&self, name: &Text, value: Value) {
        if matches!(value, Value::Func(_)) {
            LATE_METHODS.store(true, Ordering::Relaxed);
        }
        let mut dict = self.dict.borrow_mut();
        let before = dict.len();
        dict.insert(name, value);
        if dict.len() != before {
            SHAPES.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Adds to a class that has neither instances nor classes derived from it yet.
    pub fn complete(&self, attributes: impl IntoIterator<Item = (Text, Value)>) {
        let mut dict = self.dict.borrow_mut();
        for (name, value) in attributes {
            dict.insert(&name, value);
        }
        SHAPES.fetch_add(1, Ordering::Relaxed);
    }

    pub fn remove(&self, name: &str) {
        // A method of a base may come into view.
        LATE_METHODS.store(true, Ordering::Relaxed);
        self.dict.borrow_mut().remove(name);
        SHAPES.fetch_add(1, Ordering::Relaxed);
    }
}
