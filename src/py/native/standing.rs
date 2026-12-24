//! Where compiled code leaves a loop. The interpreter can go on from every statement that a region
//! runs: a loop is all state there is besides the variables, and that of the loops around the
//! statement is a few words each, from which their iterators can be made again.

use super::super::interp::{Iter, Sources};
use super::super::objects::ViewKind;
use super::super::shared::Shared;
use super::super::value::{Seen, Value};
use smallvec::SmallVec;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// Set in the address of the statement that the interpreter goes on at: that statement is done,
/// and the interpreter has its variables.
pub const AFTER: usize = 1;
/// Set in the address of a nested loop that the interpreter goes on at: with the loop's next item.
pub const NEXT: usize = 2;

/// How to make the iterator of a nested loop, given which words say where it is.
#[derive(Clone, Debug)]
pub enum Track {
    /// The next number, the end and the step.
    Range(usize),
    /// The next position in what a slot holds, and how the loop views that if it is a dict.
    Held(usize, usize, Option<ViewKind>),
    Fixed(usize, Shared<Value>),
    Enumerate(usize, Box<Self>),
    Zip(Vec<Self>),
}

/// The nested loops of a region, by the address of their statement.
pub type Tracks = HashMap<usize, Track, foldhash::fast::FixedState>;

/// What a region leaves for the interpreter to go on with.
pub struct Standing<'a> {
    /// The address of a statement, maybe marked with [`AFTER`] or [`NEXT`].
    pub at: usize,
    pub tracks: &'a Tracks,
    /// The words of the root loop, then those of the nested ones.
    pub words: &'a [i64],
    pub held: SmallVec<[Value; 2]>,
    pub seen: SmallVec<[Option<Seen>; 2]>,
}

impl Standing<'_> {
    /// The iterator of a nested loop, which is the only one to refer to it.
    pub fn iterator(&self, loop_at: usize) -> Option<Value> {
        self.follow(self.tracks.get(&loop_at)?)
    }

    fn follow(&self, track: &Track) -> Option<Value> {
        let word = |at: usize| self.words.get(at).copied();
        let position = |at| word(at).and_then(|at| usize::try_from(at).ok());
        let iter = match track {
            Track::Range(at) => Iter::Range(word(*at)?, word(at.checked_add(1)?)?, word(at.checked_add(2)?)?),
            Track::Fixed(at, items) => Iter::Tuple(items.clone(), position(*at)?),
            Track::Held(at, slot, view) => match (self.held.get(*slot)?, view) {
                (Value::List(items), None) => Iter::List(items.clone(), position(*at)?),
                (Value::Tuple(items), None) => Iter::Tuple(items.clone(), position(*at)?),
                (Value::Str(text), None) => Iter::Str(text.clone(), position(*at)?),
                (Value::Dict(dict), Some(view)) => {
                    let seen = self.seen.get(*slot).copied().flatten()?;
                    Iter::Dict(dict.clone(), position(*at)?, seen, *view)
                }
                _ => return None,
            },
            Track::Enumerate(at, inner) => Iter::Enumerate(self.follow(inner)?, word(*at)?),
            Track::Zip(inner) => {
                Iter::Zip(inner.iter().map(|inner| self.follow(inner)).collect::<Option<_>>()?, Sources::Any)
            }
        };
        Some(Value::Iter(Rc::new(RefCell::new(iter))))
    }
}
