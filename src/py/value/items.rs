//! The items of a list. The first can go and come as cheaply as the last: there may be a gap before
//! them, so that no others have to move.

use super::Value;
use std::mem::ManuallyDrop;
use std::ops::{Deref, DerefMut};

#[repr(C)]
pub struct ListItems {
    /// The items and the room after them. While there is a gap this is a part of an allocation, so
    /// it must neither grow nor be dropped.
    part: ManuallyDrop<Vec<Value>>,
    /// How many more items would fit before the first.
    gap: usize,
}

impl ListItems {
    /// Lets the items start `places` later in their allocation, or earlier if that is negative.
    ///
    /// # Safety
    /// The places passed over must be a part of the allocation without items, and then `len` items
    /// must follow.
    unsafe fn shift(&mut self, places: isize, len: usize) {
        let capacity = self.part.capacity().saturating_add_signed(places.saturating_neg());
        // SAFETY: the caller promises that this stays in the allocation, which `part` never frees.
        let part = unsafe { Vec::from_raw_parts(self.part.as_mut_ptr().offset(places), len, capacity) };
        self.part = ManuallyDrop::new(part);
        self.gap = self.gap.saturating_add_signed(places);
    }

    /// Moves the items to the start of their allocation, which `part` then is all of.
    #[inline(never)]
    fn close(&mut self) {
        let (len, items) = (self.part.len(), self.part.as_ptr());
        let Ok(gap) = isize::try_from(self.gap) else { return };
        // SAFETY: the gap is a part of the allocation, and the items are initialized wherever they
        // are moved. Nothing uses those left behind.
        unsafe {
            self.shift(gap.wrapping_neg(), 0);
            std::ptr::copy(items, self.part.as_mut_ptr(), len);
            self.part.set_len(len);
        }
    }

    /// Moves the items to an allocation of their own with room for as many again, half of it before
    /// them if they are to grow there.
    #[cold]
    fn widen(&mut self, before: bool) {
        let len = self.part.len();
        let gap = if before { (len >> 1).saturating_add(4) } else { 0 };
        let mut wider = Self::from(Vec::with_capacity(len.saturating_mul(2).saturating_add(8)));
        // SAFETY: the new allocation has room for the gap and the items after it. They move there,
        // so the old one has none any more when it is dropped.
        unsafe {
            wider.shift(gap.cast_signed(), 0);
            std::ptr::copy_nonoverlapping(self.part.as_ptr(), wider.part.as_mut_ptr(), len);
            wider.part.set_len(len);
            self.part.set_len(0);
        }
        *self = wider;
    }

    fn take_first(&mut self) -> Option<Value> {
        let rest = self.part.len().checked_sub(1)?;
        // SAFETY: there is a first item, whose place becomes a part of the gap.
        unsafe {
            let first = self.part.as_ptr().read();
            self.shift(1, rest);
            Some(first)
        }
    }

    fn add_first(&mut self, value: Value) {
        if self.gap == 0 {
            self.widen(true);
        }
        let len = self.part.len();
        // SAFETY: there is a gap, whose last place gets the value.
        unsafe {
            self.shift(-1, 0);
            self.part.as_mut_ptr().write(value);
            self.part.set_len(len.saturating_add(1));
        }
    }

    /// Lets `part` grow by one item if it has to.
    #[inline]
    fn make_room(&mut self) {
        if self.gap != 0 && self.part.len() == self.part.capacity() {
            // Closing a small gap would make room for few more, and all items move each time.
            if self.gap > self.part.len() >> 1 { self.close() } else { self.widen(false) }
        }
    }

    #[inline]
    pub fn push(&mut self, value: Value) {
        self.make_room();
        self.part.push(value);
    }

    /// Puts a value before the item at `index`, which is at most the number of items.
    pub fn insert(&mut self, index: usize, value: Value) {
        if index == 0 {
            return self.add_first(value);
        }
        self.make_room();
        self.part.insert(index, value);
    }

    /// Takes out the item at `index`, which must be there.
    pub fn remove(&mut self, index: usize) -> Value {
        let first = if index == 0 { self.take_first() } else { None };
        first.unwrap_or_else(|| self.part.remove(index))
    }

    pub fn pop(&mut self) -> Option<Value> {
        self.part.pop()
    }

    pub fn pop_if(&mut self, wanted: impl FnOnce(&mut Value) -> bool) -> Option<Value> {
        self.part.pop_if(wanted)
    }

    pub fn as_mut_ptr(&mut self) -> *mut Value {
        self.part.as_mut_ptr()
    }

    #[inline]
    pub fn get_mut(&mut self, index: usize) -> Option<&mut Value> {
        self.part.as_mut_slice().get_mut(index)
    }

    pub fn into_vec(mut self) -> Vec<Value> {
        std::mem::take(&mut *self)
    }
}

impl Deref for ListItems {
    type Target = Vec<Value>;

    #[inline]
    fn deref(&self) -> &Vec<Value> {
        &self.part
    }
}

impl DerefMut for ListItems {
    #[inline]
    fn deref_mut(&mut self) -> &mut Vec<Value> {
        if self.gap != 0 {
            self.close();
        }
        &mut self.part
    }
}

impl Drop for ListItems {
    #[inline]
    fn drop(&mut self) {
        // It is all of its allocation without a gap.
        drop(std::mem::take(&mut **self));
    }
}

impl From<Vec<Value>> for ListItems {
    #[inline]
    fn from(items: Vec<Value>) -> Self {
        Self { part: ManuallyDrop::new(items), gap: 0 }
    }
}

impl Default for ListItems {
    fn default() -> Self {
        Vec::new().into()
    }
}

impl<'a> IntoIterator for &'a ListItems {
    type Item = &'a Value;
    type IntoIter = std::slice::Iter<'a, Value>;

    fn into_iter(self) -> Self::IntoIter {
        self.part.iter()
    }
}

impl std::fmt::Debug for ListItems {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.part.fmt(f)
    }
}
