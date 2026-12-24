//! What compiled loops do to lists, dicts and sets that they use by key: finding, adding and
//! removing one item. Keys and values are numbers, short strings, tuples of those, or any value
//! that the interpreter holds.

use super::super::builtins::missing_key;
use super::super::interp::{Ex, Frame, Interp, Items, plain_compare};
use super::super::shared::Shared;
use super::super::value::hash::Query;
use super::super::value::{
    Dict, DictKind, ExcKind, IntKey, Key as DictKey, KeyRef, KeySet, ListItems, Map, TextKey, TupleKey, TypeKind, Value,
};
use super::analyze::{FIELDS, ITEM, Ty};
use super::{CMPS, Ctx, KEPT, changed, fits, kept, parts, position, read, to_bits, untag, value, word, write};
use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

/// The tag of a value in one of the interpreter's slots: twice the number of the slot, and one
/// more if it is a global.
pub const SLOT: i64 = 7;
/// The tag of a tuple of values from [`Ctx::fields`]: the first one, and [`FIELDS`] times as much
/// as how many there are.
pub const TUPLE: i64 = 8;
/// The tag of a new list of such values, which is no key.
pub const LIST: i64 = 10;
/// The tag of a new object. The word is the address of its [`super::objects::Creation`], and what
/// its attributes are is in the fields from [`ITEM`] on.
pub const OBJECT: i64 = 11;
/// The tag of a key that [`h_put`] finds where it was looked up.
pub const FOUND: i64 = 9;

const INT: i64 = super::tag(Ty::Int);

/// What to do with a key.
pub mod change {
    pub const ADD: i64 = 0;
    pub const DISCARD: i64 = 1;
    /// Removes a key that must be there.
    pub const REMOVE: i64 = 2;
    /// What [`super::h_gather`] does to a set.
    pub const APPEND: i64 = 3;
    /// Removes whatever `set.pop()` or `dict.popitem()` does, without a key.
    pub const TAKE: i64 = 4;
}

/// What the interpreter holds under a tag and a word, if that is where the value is.
#[inline]
fn lent(ctx: &Ctx, interp: &Interp, tag: i64, word: i64) -> Option<&'static Value> {
    let found: &Value = match tag {
        KEPT => kept(word),
        SLOT => {
            // SAFETY: loop regions always carry their frame, which outlives the helper.
            let frame: &Frame = unsafe { &*ctx.frame };
            read(&interp.globals, frame, (word & 1 != 0, u32::try_from(word >> 1).ok()?))
        }
        _ => return None,
    };
    // SAFETY: neither the frame, the globals nor a value native code goes over change before the
    // helper is done with it.
    Some(unsafe { &*std::ptr::from_ref(found) })
}

/// The value that a tag and a word stand for, or `None` if it takes the interpreter to handle.
#[inline]
pub fn fetch(ctx: &Ctx, interp: &Interp, tag: i64, word: i64) -> Option<Cow<'static, Value>> {
    match lent(ctx, interp, tag, word) {
        Some(Value::Undef | Value::Cell(_)) => None,
        Some(found) => Some(Cow::Borrowed(found)),
        None if matches!(tag, KEPT | SLOT) => None,
        None => Some(Cow::Owned(value(tag, word))),
    }
}

/// The parts of a tuple or list.
fn tuple(ctx: &Ctx, interp: &Interp, word: i64) -> Option<Items> {
    let word = usize::try_from(word).ok()?;
    let (count, first) = (word.checked_div(FIELDS)?, word.checked_rem(FIELDS)?);
    let parts = ctx.fields.iter().skip(first).take(count);
    parts.map(|[tag, word]| fetch(ctx, interp, *tag, *word).map(Cow::into_owned)).collect()
}

/// Like [`fetch`], but of any tag.
pub fn make(ctx: &Ctx, interp: &Interp, tag: i64, word: i64) -> Option<Value> {
    if tag == LIST {
        return tuple(ctx, interp, word).map(|items| Value::list(items.into_vec()));
    }
    if tag == OBJECT {
        let parts = ctx.fields.iter().skip(ITEM);
        // The parts are no objects, so this goes no deeper.
        return super::objects::create(word, parts.map(|[tag, word]| make(ctx, interp, *tag, *word)));
    }
    if tag != TUPLE {
        return fetch(ctx, interp, tag, word).map(Cow::into_owned);
    }
    let at = usize::try_from(word).ok()?;
    let (count, first) = (at.checked_div(FIELDS)?, at.checked_rem(FIELDS)?);
    let part = |[tag, word]: &[i64; 2]| fetch(ctx, interp, *tag, *word).map(Cow::into_owned);
    match ctx.fields.get(first..)?.get(..count)? {
        [a, b] => Some(Value::pair(part(a)?, part(b)?)),
        [a, b, c] => Some(Value::Tuple(Shared::from([part(a)?, part(b)?, part(c)?]))),
        _ => tuple(ctx, interp, word).map(|mut items| Value::short_tuple(&mut items)),
    }
}

/// Whether hashing and comparing a value runs no code of the program's.
fn simple(value: &Value) -> bool {
    match value {
        Value::Int(_) | Value::Str(_) | Value::Float(_) | Value::Bool(_) | Value::None | Value::Bytes(_) => true,
        Value::Tuple(items) => items.iter().all(simple),
        _ => false,
    }
}

/// Something to do with a key, however it is given.
trait Task {
    type Out;
    fn run<Q: Query + ?Sized>(self, key: &Q, own: impl FnOnce() -> DictKey) -> Self::Out;
}

/// Runs a task on the key that a tag and a word stand for.
#[inline]
fn with_key<T: Task>(ctx: &Ctx, interp: &Interp, tag: i64, word: i64, task: T) -> Option<T::Out> {
    if tag == INT {
        return Some(task.run(&IntKey(word), || DictKey(Value::Int(word))));
    }
    if let Some(Value::Str(text)) = lent(ctx, interp, tag, word) {
        return Some(task.run(&TextKey(text), || DictKey(Value::Str(text.clone()))));
    }
    with_other_key(ctx, interp, tag, word, task)
}

/// Keys that are neither numbers nor strings have a function of their own, so that those do not
/// pay for its stack frame.
#[inline(never)]
fn with_other_key<T: Task>(ctx: &Ctx, interp: &Interp, tag: i64, word: i64, task: T) -> Option<T::Out> {
    if tag == TUPLE {
        let mut items = tuple(ctx, interp, word)?;
        if !items.iter().all(simple) {
            return None;
        }
        let key = TupleKey(&items.clone());
        return Some(task.run(&key, || DictKey(Value::short_tuple(&mut items))));
    }
    let key = fetch(ctx, interp, tag, word)?;
    simple(&key).then(|| task.run(&KeyRef(&key), || DictKey(key.as_ref().clone())))
}

struct Look<'a>(&'a Value);

impl Task for Look<'_> {
    /// The position of an entry, or 0 for a member of a set, and what it has.
    type Out = Option<Option<(usize, Option<(Ty, i64)>)>>;

    fn run<Q: Query + ?Sized>(self, key: &Q, _: impl FnOnce() -> DictKey) -> Self::Out {
        match self.0 {
            Value::Dict(dict) => {
                let dict = dict.try_borrow().ok()?;
                Some(dict.map.get_full(key).map(|(at, _, value)| (at, number(value))))
            }
            Value::Set(set) => Some(set.try_borrow().ok()?.contains(key).then_some((0, None))),
            _ => None,
        }
    }
}

/// The type and the word of a number.
#[inline]
fn number(value: &Value) -> Option<(Ty, i64)> {
    Ty::of(value).map(|ty| (ty, to_bits(value).0))
}

pub fn give_up(ctx: &mut Ctx) -> i64 {
    ctx.set_error(changed())
}

fn held(ctx: &Ctx, slot: i64) -> &Value {
    usize::try_from(slot).ok().and_then(|slot| ctx.held.get(slot)).unwrap_or(&Value::Undef)
}

/// One more than the position of a key in a dict, or 1 for a member of a set; 0 if it is missing.
/// With the tag of a type, the first word of [`Ctx::fields`] becomes the value, which must have
/// that type.
pub extern "C" fn h_look(ctx: *mut Ctx, slot: i64, tag: i64, key: i64, ty: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    match with_key(ctx, interp, tag, key, Look(held(ctx, slot))).flatten() {
        None => give_up(ctx),
        Some(None) => 0,
        Some(Some((at, value))) => {
            if let Some(ty) = untag(ty) {
                let Some((_, bits)) = value.filter(|(found, _)| *found == ty) else { return give_up(ctx) };
                if let Some([_, word]) = ctx.fields.first_mut() {
                    *word = bits;
                }
            }
            word(at).saturating_add(1)
        }
    }
}

/// What is done with the value that a dict has for a missing key.
pub mod lack {
    /// It is put in soon, and nothing looks at the dict before that.
    pub const LATER: i64 = 1;
    /// A float is added to it, so that it does not matter if it is the integer.
    pub const FLOATS: i64 = 2;
}

/// What a dict has for a missing key, as `ty`: zero, or an error. `how` is of [`lack`].
pub extern "C" fn h_lack(ctx: *mut Ctx, slot: i64, tag: i64, key: i64, ty: i64, how: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let Some(key) = make(ctx, interp, tag, key) else { return give_up(ctx) };
    let Value::Dict(dict) = held(ctx, slot) else { return give_up(ctx) };
    let Ok(mut dict) = dict.try_borrow_mut() else { return give_up(ctx) };
    let (zero, sets) = match &dict.kind {
        DictKind::Plain | DictKind::Ordered => {
            drop(dict);
            return ctx.set_error(missing_key(&key));
        }
        DictKind::Counter => (Some(Value::Int(0)), false),
        DictKind::Default(Value::Type(kind)) => (zero(*kind), true),
        DictKind::Default(_) => (None, true),
    };
    let wanted = untag(ty);
    let zero = zero.filter(|zero| {
        let ty = Ty::of(zero);
        ty == wanted || ty == Some(Ty::Int) && wanted == Some(Ty::Float) && how & lack::FLOATS != 0
    });
    let Some(zero) = zero else {
        drop(dict);
        return give_up(ctx);
    };
    if sets && how & lack::LATER == 0 {
        dict.map.insert(DictKey(key), zero);
    }
    // All of them are zero bits.
    0
}

/// What a type makes of no arguments, if that is a number.
pub const fn zero(kind: TypeKind) -> Option<Value> {
    match kind {
        TypeKind::Int => Some(Value::Int(0)),
        TypeKind::Float => Some(Value::Float(0.0)),
        TypeKind::Bool => Some(Value::Bool(false)),
        _ => None,
    }
}

struct Put<'a> {
    dict: &'a RefCell<Dict>,
    /// One more than the position that the key had when it was last looked up, or 0.
    hint: i64,
    value: Value,
}

impl Task for Put<'_> {
    type Out = Option<()>;

    fn run<Q: Query + ?Sized>(self, key: &Q, own: impl FnOnce() -> DictKey) -> Self::Out {
        let mut dict = self.dict.try_borrow_mut().ok()?;
        let hint = self.hint.checked_sub(1).and_then(|at| usize::try_from(at).ok());
        let at = hint.filter(|at| dict.map.get_index(*at).is_some_and(|(other, _)| key.equivalent(other)));
        let (at, value) = match at {
            Some(at) => (at, self.value),
            None => match dict.map.add(key, own, self.value) {
                Ok(()) => return Some(()),
                Err(found) => found,
            },
        };
        replace(&mut dict.map, at, value)
    }
}

struct Peek<'a, F>(&'a RefCell<Dict>, F);

impl<T, F: FnOnce(&Value) -> Option<T>> Task for Peek<'_, F> {
    type Out = Option<T>;

    fn run<Q: Query + ?Sized>(self, key: &Q, _: impl FnOnce() -> DictKey) -> Self::Out {
        self.0.try_borrow().ok()?.map.get(key).and_then(self.1)
    }
}

/// Where the item is that a tag and a word say, among `len`.
fn item_at((kind, at): (i64, i64), len: usize) -> Option<usize> {
    position(at, len).filter(|_| kind == INT)
}

/// `look` at an item of a list or tuple, or at what a dict has for a key.
pub fn peek_item<T>(
    ctx: &Ctx,
    interp: &Interp,
    object: &Value,
    key: (i64, i64),
    look: impl FnOnce(&Value) -> Option<T>,
) -> Option<T> {
    match object {
        Value::List(items) => {
            let items = items.try_borrow().ok()?;
            look(items.get(item_at(key, items.len())?)?)
        }
        Value::Tuple(items) => look(items.get(item_at(key, items.len())?)?),
        Value::Dict(dict) => with_key(ctx, interp, key.0, key.1, Peek(dict, look))?,
        _ => None,
    }
}

/// Sets an item of a list, or what a dict has for a key.
pub fn set_item(ctx: &Ctx, interp: &Interp, object: &Value, key: (i64, i64), value: Value) -> Option<()> {
    match object {
        Value::List(items) => {
            let mut items = items.try_borrow_mut().ok()?;
            let at = item_at(key, items.len())?;
            let old = std::mem::replace(items.get_mut(at)?, value);
            // The list has to be free again when that goes.
            drop(items);
            drop(old);
            Some(())
        }
        Value::Dict(dict) => with_key(ctx, interp, key.0, key.1, Put { dict, hint: 0, value })?,
        _ => None,
    }
}

/// Holds a list or tuple in a slot for a nested loop over it, or `[start:end]` of it if the slot is
/// given inverted. Compiled code refreshes the slots afterwards.
pub extern "C" fn h_take(ctx: *mut Ctx, slot: i64, kind: i64, word: i64, start: i64, end: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let within = |len: usize| {
        let at = |bound: i64| {
            let len = i64::try_from(len).unwrap_or(i64::MAX);
            let bound = if bound < 0 { bound.saturating_add(len) } else { bound };
            usize::try_from(bound.clamp(0, len)).unwrap_or(0)
        };
        at(start)..at(end)
    };
    let whole = slot >= 0;
    let taken = fetch(ctx, interp, kind, word).and_then(|object| match &*object {
        Value::List(_) | Value::Tuple(_) if whole => Some(object.into_owned()),
        Value::List(items) => {
            let items = items.try_borrow().ok()?;
            Some(Value::list(items.get(within(items.len())).unwrap_or_default().to_vec()))
        }
        Value::Tuple(items) => {
            Some(Value::Tuple(items.get(within(items.len())).unwrap_or_default().iter().cloned().collect()))
        }
        _ => None,
    });
    let slot = usize::try_from(if whole { slot } else { !slot }).unwrap_or(usize::MAX);
    match (taken, ctx.held.get_mut(slot)) {
        (Some(taken), Some(held)) => {
            *held = taken;
            0
        }
        _ => give_up(ctx),
    }
}

/// Gives the entry at a position of a dict another value.
fn replace(map: &mut Map, at: usize, value: Value) -> Option<()> {
    match (map.value_at(at)?, value) {
        // Replacing a number by another takes no general drop.
        (Value::Int(old), Value::Int(new)) => *old = new,
        (Value::Float(old), Value::Float(new)) => *old = new,
        (old, new) => drop(std::mem::replace(old, new)),
    }
    Some(())
}

/// `dict[key] = value`. The tag [`FOUND`] says that the key is at `hint`.
pub extern "C" fn h_put(ctx: *mut Ctx, slot: i64, hint: i64, tag: i64, key: i64, value: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let Some([kind, _]) = ctx.fields.last().copied() else { return give_up(ctx) };
    let Some(value) = make(ctx, interp, kind, value) else { return give_up(ctx) };
    let Value::Dict(dict) = held(ctx, slot) else { return give_up(ctx) };
    if tag == FOUND {
        let at = hint.checked_sub(1).and_then(|at| usize::try_from(at).ok());
        let done = at.and_then(|at| replace(&mut dict.try_borrow_mut().ok()?.map, at, value));
        return if done.is_some() { 0 } else { give_up(ctx) };
    }
    match with_key(ctx, interp, tag, key, Put { dict, hint, value }) {
        Some(Some(())) => 0,
        _ => give_up(ctx),
    }
}

struct Change<'a>(&'a Value, i64);

impl Task for Change<'_> {
    /// Whether the key was there, for the changes that remove it. `None` is up to the interpreter.
    type Out = Option<bool>;

    fn run<Q: Query + ?Sized>(self, key: &Q, own: impl FnOnce() -> DictKey) -> Self::Out {
        Some(match (self.0, self.1) {
            (Value::Set(set), change::ADD) => set.try_borrow_mut().ok()?.add(key, own),
            (Value::Set(set), _) => set.try_borrow_mut().ok()?.remove(key),
            (Value::Dict(dict), change::DISCARD | change::REMOVE) => {
                // The value goes once the dict is free again.
                let old = dict.try_borrow_mut().ok()?.map.remove(key);
                old.is_some()
            }
            _ => return None,
        })
    }
}

/// What [`change::TAKE`] does, or `None` if the interpreter has to: most often to say that there
/// is nothing left.
fn take(store: &Value) -> Option<()> {
    match store {
        Value::Set(set) => super::super::sets::pop(&mut *set.try_borrow_mut().ok()?).ok().map(drop),
        Value::Dict(dict) => {
            // The entry goes once the dict is free again.
            let entry = dict.try_borrow_mut().ok()?.map.pop();
            entry.map(drop)
        }
        _ => None,
    }
}

/// Adds a key to a set or removes one from a set or dict, as `how` says.
pub extern "C" fn h_change(ctx: *mut Ctx, slot: i64, tag: i64, key: i64, how: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    if how == change::TAKE {
        return if take(held(ctx, slot)).is_some() { 0 } else { give_up(ctx) };
    }
    match with_key(ctx, interp, tag, key, Change(held(ctx, slot), how)).flatten() {
        None => give_up(ctx),
        Some(false) if how == change::REMOVE => {
            // A counter lets go of what it does not have.
            let counts =
                matches!(held(ctx, slot), Value::Dict(dict) if matches!(dict.borrow().kind, DictKind::Counter));
            match make(ctx, interp, tag, key) {
                Some(key) if !counts => ctx.set_error(missing_key(&key)),
                _ => give_up(ctx),
            }
        }
        Some(_) => 0,
    }
}

/// Appends to a list and returns the address of its items. The first word of [`Ctx::fields`]
/// becomes their number.
pub extern "C" fn h_append(ctx: *mut Ctx, slot: i64, tag: i64, item: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let Some(item) = make(ctx, interp, tag, item) else { return give_up(ctx) };
    let Value::List(list) = held(ctx, slot) else { return give_up(ctx) };
    let Ok(mut items) = list.try_borrow_mut() else { return give_up(ctx) };
    items.push(item);
    let (data, len) = (items.as_mut_ptr().expose_provenance(), items.len());
    drop(items);
    if let Some([_, count]) = ctx.fields.first_mut() {
        *count = word(len);
    }
    word(data)
}

struct Gather<'a> {
    dict: &'a RefCell<Dict>,
    item: Value,
    /// Adds to a set rather than a list.
    set: bool,
    /// Missing keys get an empty one.
    default: bool,
}

impl Task for Gather<'_> {
    /// Whether the key was there. `None` is up to the interpreter.
    type Out = Option<bool>;

    fn run<Q: Query + ?Sized>(self, key: &Q, own: impl FnOnce() -> DictKey) -> Self::Out {
        let mut dict = self.dict.try_borrow_mut().ok()?;
        if let Some(found) = dict.map.get(key) {
            match found {
                Value::List(list) if !self.set => list.try_borrow_mut().ok()?.push(self.item),
                Value::Set(set) if self.set => {
                    set.try_borrow_mut().ok()?.insert(DictKey(self.item));
                }
                _ => return None,
            }
            return Some(true);
        }
        let made = match &dict.kind {
            DictKind::Default(Value::Type(TypeKind::List)) => !self.set,
            DictKind::Default(Value::Type(TypeKind::Set)) => self.set,
            DictKind::Plain | DictKind::Ordered if !self.default => return Some(false),
            _ => self.default,
        };
        if !made {
            return None;
        }
        let value = if self.set {
            let mut set = KeySet::default();
            set.insert(DictKey(self.item));
            Value::set(set)
        } else {
            Value::list(vec![self.item])
        };
        dict.map.insert(own(), value);
        Some(true)
    }
}

/// `dict[key].append(item)` or `.add(item)`, which `how` says. With `default` the list or set is
/// what `dict.setdefault(key, [])` or `(key, set())` returns.
pub extern "C" fn h_gather(ctx: *mut Ctx, slot: i64, tag: i64, key: i64, item: i64, how: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let Some([of_item, default]) = ctx.fields.last().copied() else { return give_up(ctx) };
    let Some(item) = make(ctx, interp, of_item, item) else { return give_up(ctx) };
    let Value::Dict(dict) = held(ctx, slot) else { return give_up(ctx) };
    let set = how == change::ADD;
    if set && !simple(&item) {
        return give_up(ctx);
    }
    match with_key(ctx, interp, tag, key, Gather { dict, item, set, default: default != 0 }).flatten() {
        Some(true) => 0,
        Some(false) => match make(ctx, interp, tag, key) {
            Some(key) => ctx.set_error(missing_key(&key)),
            None => give_up(ctx),
        },
        None => give_up(ctx),
    }
}

/// Takes the last item off a list, which must be of type `ty`.
pub extern "C" fn h_pop(ctx: *mut Ctx, slot: i64, ty: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, _) = unsafe { parts(ctx) };
    let Value::List(list) = held(ctx, slot) else { return give_up(ctx) };
    let Ok(mut stack) = list.try_borrow_mut() else { return give_up(ctx) };
    match stack.pop_if(|last| Ty::of(last).is_some() && Ty::of(last) == untag(ty)) {
        Some(top) => to_bits(&top).0,
        None if stack.is_empty() => {
            drop(stack);
            ctx.set_error(Interp::exc(ExcKind::IndexError, "pop from empty list"))
        }
        None => {
            drop(stack);
            give_up(ctx)
        }
    }
}

/// How many entries or members a dict or set has.
pub extern "C" fn h_size(ctx: *mut Ctx, slot: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, _) = unsafe { parts(ctx) };
    let size = match held(ctx, slot) {
        Value::Dict(dict) => dict.try_borrow().ok().map(|dict| dict.map.len()),
        Value::Set(set) => set.try_borrow().ok().map(|set| set.len()),
        _ => None,
    };
    size.map_or_else(|| give_up(ctx), word)
}

/// Assigns a variable that stays in the interpreter's slot, whose word is that of [`SLOT`].
pub extern "C" fn h_store(ctx: *mut Ctx, tag: i64, value: i64, to: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let Some(value) = make(ctx, interp, tag, value) else { return give_up(ctx) };
    // SAFETY: loop regions always carry their frame.
    let frame = unsafe { &mut *ctx.frame };
    write(interp, frame, (to & 1 != 0, u32::try_from(to >> 1).unwrap_or(u32::MAX)), value);
    0
}

/// Takes a tuple or list apart. The first fields say what each part is for: a tag and a word as of
/// [`SLOT`] for the interpreter's, or a type whose word it becomes.
pub extern "C" fn h_unpack(ctx: *mut Ctx, tag: i64, value: i64, count: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let done = match make_parts(ctx, interp, tag, value) {
        Some(Parts::Made(items)) => spread(ctx, interp, &items, count),
        Some(Parts::Tuple(items)) => spread(ctx, interp, &items, count),
        Some(Parts::List(items)) => items.try_borrow().ok().and_then(|items| spread(ctx, interp, &items, count)),
        None => None,
    };
    if done.is_some() { 0 } else { give_up(ctx) }
}

/// What is taken apart, kept while its parts replace the variable it may come from.
enum Parts {
    Made(Items),
    Tuple(Shared<Value>),
    List(Rc<RefCell<ListItems>>),
}

#[inline]
fn make_parts(ctx: &Ctx, interp: &Interp, tag: i64, word: i64) -> Option<Parts> {
    if matches!(tag, TUPLE | LIST) {
        return tuple(ctx, interp, word).map(Parts::Made);
    }
    match &*fetch(ctx, interp, tag, word)? {
        Value::Tuple(items) => Some(Parts::Tuple(items.clone())),
        Value::List(items) => Some(Parts::List(items.clone())),
        _ => None,
    }
}

/// Gives each of `items` to what is there for it, if all fit.
fn spread(ctx: &mut Ctx, interp: &mut Interp, items: &[Value], count: i64) -> Option<()> {
    let count = usize::try_from(count).ok().filter(|count| *count == items.len())?;
    let fields = ctx.fields.get_mut(..count)?;
    let fit = |([kind, _], item): (&[i64; 2], &Value)| *kind == SLOT || untag(*kind).is_some_and(|ty| fits(item, ty));
    if !fields.iter().zip(items).all(fit) {
        return None;
    }
    // SAFETY: loop regions always carry their frame.
    let frame = unsafe { &mut *ctx.frame };
    for ([kind, word], item) in fields.iter_mut().zip(items) {
        if *kind == SLOT {
            write(interp, frame, (*word & 1 != 0, u32::try_from(*word >> 1).unwrap_or(u32::MAX)), item.clone());
        } else {
            *word = to_bits(item).0;
        }
    }
    Some(())
}

/// A comparison of what is no number, if it runs no code of the program's.
pub extern "C" fn h_same(ctx: *mut Ctx, op: i64, one: i64, a: i64, other: i64, b: i64) -> i64 {
    // SAFETY: called only from native code with its live context.
    let (ctx, interp) = unsafe { parts(ctx) };
    let op = usize::try_from(op).ok().and_then(|op| CMPS.get(op)).copied();
    let found = fetch(ctx, interp, one, a).zip(fetch(ctx, interp, other, b));
    let same = op.zip(found).and_then(|(op, (a, b))| plain_compare(op, &a, &b));
    same.map_or_else(|| give_up(ctx), i64::from)
}

/// Nothing is left of an error that the interpreter deals with after all.
pub fn forget(ctx: &mut Ctx) {
    (ctx.err, ctx.depth, ctx.error, ctx.unclear) = (0, 0, None::<Ex>, false);
    ctx.frames.clear();
}
