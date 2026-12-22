//! Strings, bytes and tuples: immutable sequences that values share. Behind a single pointer are
//! the number of owners, the length and the items. An `Rc<[T]>` has its length beside the pointer,
//! which would make every `Value` half as large again, and it cannot grow: here `text += more`
//! extends a string that nothing else holds in place, so that building one takes linear time.

use std::alloc::{Layout, alloc, alloc_zeroed, dealloc, handle_alloc_error, realloc};
use std::borrow::{Borrow, Cow};
use std::ffi::c_void;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::mem::{ManuallyDrop, needs_drop};
use std::ops::Deref;
use std::ptr::NonNull;

pub const fn wide(count: u32) -> usize {
    let [a, b, c, d] = count.to_le_bytes();
    usize::from_le_bytes([a, b, c, d, 0, 0, 0, 0])
}

#[repr(C)]
struct Head {
    owners: u32,
    /// How many more items there is room for, and what is known of a text.
    spare: u32,
    len: usize,
}

/// The bits of `spare` that are room. The others say that a text was found to be ASCII, or not.
const ROOM: u32 = (1 << 30) - 1;
pub const ASCII: u32 = 1 << 30;
const OTHER: u32 = 1 << 31;
/// For items that own something, the bit says that the room is taken by items that do not count as
/// such: what a tuple of a class of its own has besides them.
const HIDDEN: u32 = ASCII;

/// Where [`ASCII`], the length and the items are from the start of an allocation.
pub const KNOWN: usize = std::mem::offset_of!(Head, spare);
pub const LEN: usize = std::mem::offset_of!(Head, len);
pub const ITEMS: usize = size_of::<Head>();

/// Sizes of allocations that grow are rounded up to this, as the allocator does.
const STEP: usize = 16;

pub struct Shared<T> {
    head: NonNull<Head>,
    items: PhantomData<T>,
}

impl<T> Shared<T> {
    const FITS: () = assert!(size_of::<T>() > 0 && align_of::<T>() <= align_of::<Head>());

    fn layout(capacity: usize) -> Layout {
        let () = Self::FITS;
        let size = capacity.checked_mul(size_of::<T>()).and_then(|size| size.checked_add(ITEMS));
        size.and_then(|size| Layout::from_size_align(size, align_of::<Head>()).ok())
            .unwrap_or_else(|| handle_alloc_error(Layout::new::<Head>()))
    }

    /// An allocation of this layout, with nothing in it but the head.
    fn headed(memory: *mut u8, layout: Layout, spare: u32, len: usize) -> Self {
        let Some(head) = NonNull::new(memory.cast::<c_void>().cast::<Head>()) else { handle_alloc_error(layout) };
        // SAFETY: `memory` was allocated with `layout`, which is aligned for a `Head` and begins
        // with one.
        unsafe { head.write(Head { owners: 1, spare, len }) };
        Self { head, items: PhantomData }
    }

    /// An empty allocation with room for `capacity` items or a billion.
    fn with_room(capacity: usize) -> Self {
        let room = u32::try_from(capacity).unwrap_or(ROOM).min(ROOM);
        let layout = Self::layout(wide(room));
        // SAFETY: the layout has room for a `Head`, so its size is not zero.
        Self::headed(unsafe { alloc(layout) }, layout, room, 0)
    }

    /// Takes `len` items from `source` by copying their memory.
    ///
    /// # Safety
    ///
    /// `source` must point to that many items, which the caller may no longer use unless `T` is
    /// `Copy`.
    unsafe fn taken(source: *const T, len: usize) -> Self {
        let layout = Self::layout(len);
        // SAFETY: as in `with_room`. The allocation is new, so it cannot overlap the source, and
        // has room for `len` items after the head.
        unsafe {
            let shared = Self::headed(alloc(layout), layout, 0, len);
            shared.start().copy_from_nonoverlapping(source, len);
            shared
        }
    }

    const fn start(&self) -> *mut T {
        self.head.as_ptr().wrapping_add(1).cast()
    }

    const fn head(&self) -> &Head {
        // SAFETY: the head stays initialized for as long as there is an owner. Nothing writes to it
        // while this reference lives: only the methods of this one thread's owners do.
        unsafe { self.head.as_ref() }
    }

    pub const fn as_ptr(&self) -> *const T {
        self.start()
    }

    pub fn ptr_eq(&self, other: &Self) -> bool {
        self.head == other.head
    }

    const fn room(&self) -> u32 {
        self.head().spare & ROOM
    }

    const fn capacity(&self) -> usize {
        self.head().len.saturating_add(wide(self.room()))
    }

    /// Makes room for `more` items and then some. The caller is the only owner.
    #[cold]
    fn reserve(&mut self, more: u32) {
        let (len, old) = (self.head().len, Self::layout(self.capacity()));
        let needed = len.saturating_add(wide(more));
        let wanted = Self::layout(needed.saturating_add(needed / 4)).size().next_multiple_of(STEP);
        let items = wanted.saturating_sub(ITEMS).checked_div(size_of::<T>()).unwrap_or(0);
        let room = u32::try_from(items.saturating_sub(len)).unwrap_or(ROOM).clamp(more, ROOM);
        let new = Self::layout(len.saturating_add(wide(room)));
        let known = self.head().spare & !ROOM;
        // SAFETY: `old` is the layout of the allocation, and the size of `new` is valid for it.
        let memory = unsafe { realloc(self.head.as_ptr().cast(), old, new.size()) };
        let Some(head) = NonNull::new(memory.cast::<c_void>().cast::<Head>()) else { handle_alloc_error(new) };
        self.head = head;
        // SAFETY: the allocation starts with a copy of the old head.
        unsafe { self.head.as_mut() }.spare = room | known;
    }

    /// Adds an item. The caller is the only owner.
    fn push(&mut self, item: T) {
        if self.room() == 0 {
            self.reserve(1);
        }
        // SAFETY: there is room for an item after the last, and no other reference to the head.
        unsafe {
            self.start().add(self.head().len).write(item);
            let head = self.head.as_mut();
            head.len = head.len.wrapping_add(1);
            head.spare = head.spare.wrapping_sub(1);
        }
    }

    #[inline(never)]
    fn free(&mut self) {
        let layout = Self::layout(self.capacity());
        // SAFETY: this is the last owner, so nothing uses the items or the allocation after this.
        unsafe {
            if needs_drop::<T>() {
                let items = self.head().len.wrapping_add(self.hidden().len());
                std::ptr::slice_from_raw_parts_mut(self.start(), items).drop_in_place();
            }
            dealloc(self.head.as_ptr().cast(), layout);
        }
    }
}

impl<T> Shared<T> {
    const OWNING: () = assert!(needs_drop::<T>());

    /// Items with others behind them that only `hidden` shows.
    pub fn with_hidden(mut items: Vec<T>, hidden: Vec<T>) -> Self {
        let () = Self::OWNING;
        let (len, room) = (items.len(), u32::try_from(hidden.len()).unwrap_or(ROOM).min(ROOM));
        items.extend(hidden);
        let mut shared = Self::from(items);
        if wide(room).checked_add(len) == Some(shared.len()) {
            // SAFETY: the head is initialized, and this is the only owner. The room it speaks of
            // holds the last items.
            let head = unsafe { shared.head.as_mut() };
            (head.len, head.spare) = (len, room | HIDDEN);
        }
        shared
    }

    #[inline]
    pub const fn hidden(&self) -> &[T] {
        if !needs_drop::<T>() || self.head().spare & HIDDEN == 0 {
            return &[];
        }
        // SAFETY: the bit says that the room after the items is initialized, as `with_hidden` did.
        unsafe { std::slice::from_raw_parts(self.start().add(self.head().len), wide(self.room())) }
    }
}

impl<T: Copy> Shared<T> {
    /// Adds items in place, unless there is another owner.
    #[inline]
    pub fn extend(&mut self, more: &[T]) -> bool {
        let Some(count) = u32::try_from(more.len()).ok().filter(|count| *count <= ROOM) else { return false };
        if self.head().owners != 1 {
            return false;
        }
        if self.room() < count {
            self.reserve(count);
        }
        // SAFETY: there is room after the last item. `more` is not in this allocation, whose only
        // owner is borrowed mutably.
        unsafe {
            self.start().add(self.head().len).copy_from_nonoverlapping(more.as_ptr(), more.len());
            let head = self.head.as_mut();
            head.len = head.len.wrapping_add(more.len());
            head.spare = head.spare.wrapping_sub(count);
        }
        true
    }
}

impl Shared<u8> {
    pub fn zeroed(len: usize) -> Self {
        let layout = Self::layout(len);
        // SAFETY: as in `with_room`.
        Self::headed(unsafe { alloc_zeroed(layout) }, layout, 0, len)
    }
}

impl<T> Clone for Shared<T> {
    #[inline]
    fn clone(&self) -> Self {
        let Some(owners) = self.head().owners.checked_add(1) else { std::process::abort() };
        // SAFETY: the head is initialized, and no reference to it is live.
        unsafe { (*self.head.as_ptr()).owners = owners };
        Self { head: self.head, items: PhantomData }
    }
}

impl<T> Drop for Shared<T> {
    #[inline]
    fn drop(&mut self) {
        let owners = self.head().owners;
        if owners == 1 {
            self.free();
        } else {
            // SAFETY: as in `clone`.
            unsafe { (*self.head.as_ptr()).owners = owners.wrapping_sub(1) };
        }
    }
}

impl<T> Shared<T> {
    /// The items, to be changed, unless there is another owner.
    pub fn own_items(&mut self) -> Option<&mut [T]> {
        // SAFETY: as in `deref`, and the only owner is borrowed mutably.
        (self.head().owners == 1).then(|| unsafe { std::slice::from_raw_parts_mut(self.start(), self.head().len) })
    }
}

impl<T> Deref for Shared<T> {
    type Target = [T];

    #[inline]
    fn deref(&self) -> &[T] {
        // SAFETY: the first `len` items are initialized, and do not change while there is a
        // reference to one of their owners.
        unsafe { std::slice::from_raw_parts(self.start(), self.head().len) }
    }
}

impl<T> FromIterator<T> for Shared<T> {
    fn from_iter<I: IntoIterator<Item = T>>(items: I) -> Self {
        let items = items.into_iter();
        let mut shared = Self::with_room(items.size_hint().0);
        items.for_each(|item| shared.push(item));
        shared
    }
}

impl<T> From<Vec<T>> for Shared<T> {
    fn from(items: Vec<T>) -> Self {
        let mut items = ManuallyDrop::new(items);
        // SAFETY: the items move out of the vector, which then has none, and is freed.
        unsafe {
            let shared = Self::taken(items.as_ptr(), items.len());
            items.set_len(0);
            ManuallyDrop::drop(&mut items);
            shared
        }
    }
}

impl<T, const N: usize> From<[T; N]> for Shared<T> {
    #[inline]
    fn from(items: [T; N]) -> Self {
        let items = ManuallyDrop::new(items);
        // SAFETY: the items move out of the array, which is not dropped.
        unsafe { Self::taken(items.as_ptr(), N) }
    }
}

impl<T: Copy> From<&[T]> for Shared<T> {
    #[inline]
    fn from(items: &[T]) -> Self {
        // SAFETY: the items are `Copy`.
        unsafe { Self::taken(items.as_ptr(), items.len()) }
    }
}

impl<T: PartialEq> PartialEq for Shared<T> {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

impl<T: fmt::Debug> fmt::Debug for Shared<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        (**self).fmt(f)
    }
}

/// A string.
#[derive(Clone)]
pub struct Text(Shared<u8>);

impl Text {
    #[inline]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }

    /// Adds text in place, unless there is another owner.
    #[inline]
    pub fn extend(&mut self, more: &str) -> bool {
        let known = self.known();
        let added = self.0.extend(more.as_bytes());
        if added && known == ASCII && !more.is_ascii() {
            self.know(OTHER);
        }
        added
    }

    const fn known(&self) -> u32 {
        self.0.head().spare & !ROOM
    }

    fn know(&self, kind: u32) {
        let spare = self.0.room() | kind;
        // SAFETY: the head is initialized, and no reference to it is live.
        unsafe { (*self.0.head.as_ptr()).spare = spare };
    }

    /// Whether the text is ASCII, which is looked up in it only once.
    #[inline]
    pub fn is_ascii(&self) -> bool {
        match self.known() {
            0 => self.find_ascii(),
            known => known == ASCII,
        }
    }

    fn find_ascii(&self) -> bool {
        let ascii = str::is_ascii(self);
        self.know(if ascii { ASCII } else { OTHER });
        ascii
    }

    /// The text that bytes are, without a copy of them.
    ///
    /// # Safety
    ///
    /// They must be valid UTF-8.
    pub const unsafe fn from_utf8_unchecked(bytes: Shared<u8>) -> Self {
        Self(bytes)
    }
}

impl Deref for Text {
    type Target = str;

    #[inline]
    fn deref(&self) -> &str {
        // SAFETY: the bytes always come from a `str`, or from the caller of `from_utf8_unchecked`.
        unsafe { std::str::from_utf8_unchecked(&self.0) }
    }
}

impl From<&str> for Text {
    #[inline]
    fn from(text: &str) -> Self {
        Self(Shared::from(text.as_bytes()))
    }
}

impl From<String> for Text {
    #[inline]
    fn from(text: String) -> Self {
        Self::from(text.as_str())
    }
}

impl From<&String> for Text {
    fn from(text: &String) -> Self {
        Self::from(text.as_str())
    }
}

impl From<Cow<'_, str>> for Text {
    fn from(text: Cow<'_, str>) -> Self {
        Self::from(&*text)
    }
}

impl Default for Text {
    fn default() -> Self {
        Self::from("")
    }
}

impl AsRef<str> for Text {
    fn as_ref(&self) -> &str {
        self
    }
}

impl Borrow<str> for Text {
    fn borrow(&self) -> &str {
        self
    }
}

impl PartialEq for Text {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.ptr_eq(other) || **self == **other
    }
}

impl Eq for Text {}

impl PartialOrd for Text {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Text {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (**self).cmp(&**other)
    }
}

/// As the `str` hashes, which looks texts up.
impl Hash for Text {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        (**self).hash(state);
    }
}

impl fmt::Debug for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        (**self).fmt(f)
    }
}

impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        (**self).fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::{Shared, Text};
    use std::rc::Rc;

    #[test]
    fn items_are_dropped_once_with_the_last_owner() {
        let item = Rc::new(1);
        let vector = Shared::from(vec![item.clone(), item.clone()]);
        let array = Shared::from([item.clone()]);
        let collected = [&item; 5].into_iter().filter(|item| ***item == 1).cloned().collect::<Shared<_>>();
        assert_eq!((vector.len(), array.len(), collected.len()), (2, 1, 5));
        let second = vector.clone();
        assert!(second.ptr_eq(&vector) && !array.ptr_eq(&collected));
        drop(vector);
        assert_eq!(Rc::strong_count(&item), 9);
        drop((second, array, collected));
        assert_eq!(Rc::strong_count(&item), 1);
        assert!(Shared::<Rc<i32>>::from(Vec::new()).is_empty());
        let tagged = Shared::with_hidden(vec![item.clone()], vec![item.clone(), item.clone()]);
        assert_eq!((tagged.len(), tagged.hidden().len(), Rc::strong_count(&item)), (1, 2, 4));
        assert_eq!(Shared::from([item.clone()]).hidden(), []);
        drop(tagged);
        assert_eq!(Rc::strong_count(&item), 1);
    }

    #[test]
    fn only_a_text_without_other_owners_grows() {
        let mut text = Text::from("a");
        let mut expected = String::from("a");
        for n in 0..3000 {
            let more = "é".repeat(n % 7);
            assert!(text.extend(&more));
            expected.push_str(&more);
            assert_eq!(*text, *expected);
        }
        let other = text.clone();
        assert!(!text.extend("b"));
        drop(other);
        assert!(text.extend("b") && text.ends_with("éb"));
        let mut text = Text::from("plain");
        assert!(text.is_ascii() && text.extend("er") && text.is_ascii());
        assert!(text.extend("é") && !text.is_ascii() && text.extend("e".repeat(99).as_str()) && !text.is_ascii());
    }

    #[test]
    fn zeroed_bytes_can_be_written() {
        let mut bytes = Shared::zeroed(3);
        bytes.own_items().and_then(|items| items.last_mut().map(|last| *last = 7)).unwrap_or_default();
        assert_eq!(*bytes, [0, 0, 7]);
        let other = bytes.clone();
        assert!(bytes.own_items().is_none() && other == bytes);
    }
}
