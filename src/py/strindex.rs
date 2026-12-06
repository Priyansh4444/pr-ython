//! Character positions in long strings.
//!
//! Python indexes strings by character, Rust stores them as UTF-8, so `s[i]`, `s[a:b]` and
//! `len(s)` on a non-ASCII string need a scan, and even an ASCII string needs `is_ascii()` to
//! know it can skip one. A loop walking a long string (`while j < len(s): c = s[j]`) would scan
//! it once per step. Instead, the last few long strings used this way keep their length, whether
//! they are ASCII, and the byte offset of every 64th character, so each access costs at most a
//! 64-character walk.
//!
//! Entries hold the string's `Rc`, so its address cannot be reused by another string while the
//! entry exists, and strings are immutable, so an entry never goes stale.

use std::cell::RefCell;
use std::rc::Rc;

/// Strings shorter than this are scanned directly: the scan is cheaper than a lookup.
const DIRECT: usize = 256;
/// Characters between recorded byte offsets.
const STRIDE: usize = 64;
/// Long strings remembered at once.
const SLOTS: usize = 4;

struct Entry {
    text: Rc<str>,
    ascii: bool,
    chars: usize,
    /// `marks[k]` is the byte offset of character `k * STRIDE`; empty for ASCII.
    marks: Vec<usize>,
}

impl Entry {
    fn new(text: &Rc<str>) -> Self {
        let ascii = text.is_ascii();
        if ascii {
            return Self { text: Rc::clone(text), ascii, chars: text.len(), marks: Vec::new() };
        }
        let mut marks = Vec::with_capacity((text.len() / STRIDE).saturating_add(1));
        let mut chars = 0;
        for (n, (byte, _)) in text.char_indices().enumerate() {
            if n % STRIDE == 0 {
                marks.push(byte);
            }
            chars = n.saturating_add(1);
        }
        Self { text: Rc::clone(text), ascii, chars, marks }
    }

    fn byte_offset(&self, position: usize) -> usize {
        if self.ascii {
            return position.min(self.text.len());
        }
        let start = self.marks.get(position / STRIDE).copied().unwrap_or(self.text.len());
        let rest = self.text.get(start..).unwrap_or_default();
        rest.char_indices().nth(position % STRIDE).map_or(self.text.len(), |(byte, _)| start.saturating_add(byte))
    }

    fn char_index(&self, byte: usize) -> usize {
        if self.ascii {
            return byte.min(self.text.len());
        }
        let mark = self.marks.partition_point(|&offset| offset <= byte).saturating_sub(1);
        let start = self.marks.get(mark).copied().unwrap_or(0);
        let rest = self.text.get(start..).unwrap_or_default();
        mark.saturating_mul(STRIDE).saturating_add(super::builtins::char_index(rest, byte.saturating_sub(start)))
    }
}

thread_local! {
    static CACHE: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
}

fn with_entry<T>(text: &Rc<str>, read: impl FnOnce(&Entry) -> T) -> T {
    CACHE.with(|cache| {
        let mut entries = cache.borrow_mut();
        if let Some(entry) = entries.iter().find(|entry| Rc::ptr_eq(&entry.text, text)) {
            return read(entry);
        }
        let entry = Entry::new(text);
        let result = read(&entry);
        if entries.len() < SLOTS {
            entries.push(entry);
        } else if let Some(slot) = entries.iter_mut().min_by_key(|entry| entry.text.len()) {
            // The shortest string is the cheapest to index again. Slices of a long string
            // (`for m in ...: r = s[a:b]; len(r)`) then churn the short slots while the
            // long string keeps its index.
            *slot = entry;
        }
        result
    })
}

/// Whether `text` is ASCII, and its length in characters.
pub fn shape(text: &Rc<str>) -> (bool, usize) {
    if text.len() < DIRECT {
        return if text.is_ascii() { (true, text.len()) } else { (false, text.chars().count()) };
    }
    with_entry(text, |entry| (entry.ascii, entry.chars))
}

/// The byte offset of character `position`, or the string's length past the end.
pub fn byte_offset(text: &Rc<str>, position: usize) -> usize {
    if text.len() < DIRECT {
        return super::builtins::byte_offset(text, position);
    }
    with_entry(text, |entry| entry.byte_offset(position))
}

/// The character position of byte offset `byte`.
pub fn char_index(text: &Rc<str>, byte: usize) -> usize {
    if text.len() < DIRECT {
        return super::builtins::char_index(text, byte);
    }
    with_entry(text, |entry| entry.char_index(byte))
}

/// The character at `position`, which must be in range, as a slice of `text`.
pub fn char_at(text: &Rc<str>, position: usize) -> Option<&str> {
    let start = byte_offset(text, position);
    let width = text.get(start..)?.chars().next()?.len_utf8();
    text.get(start..start.checked_add(width)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_match_a_direct_scan() {
        let text: Rc<str> = Rc::from("aé日🙂b".repeat(97).as_str());
        let expected: Vec<usize> = text.char_indices().map(|(byte, _)| byte).collect();
        assert_eq!(shape(&text), (false, expected.len()));
        for (position, &byte) in expected.iter().enumerate() {
            assert_eq!(byte_offset(&text, position), byte);
            assert_eq!(char_at(&text, position).map(str::to_string), text.chars().nth(position).map(String::from));
        }
        for (byte, _) in text.char_indices() {
            assert_eq!(char_index(&text, byte), text.get(..byte).map_or(0, |prefix| prefix.chars().count()));
        }
        assert_eq!(char_index(&text, text.len()), expected.len());
        assert_eq!(byte_offset(&text, expected.len()), text.len());
        assert_eq!(byte_offset(&text, usize::MAX), text.len());
        let ascii: Rc<str> = Rc::from("x".repeat(300).as_str());
        assert_eq!(shape(&ascii), (true, 300));
        assert_eq!(byte_offset(&ascii, 299), 299);
    }

    #[test]
    fn many_strings_share_the_slots() {
        let texts: Vec<Rc<str>> = (0..10).map(|n| Rc::from(format!("{n}é").repeat(200).as_str())).collect();
        for _ in 0..3 {
            for text in &texts {
                assert_eq!(shape(text), (false, text.chars().count()));
                assert_eq!(byte_offset(text, 3), text.char_indices().nth(3).map_or(0, |(byte, _)| byte));
            }
        }
    }
}
