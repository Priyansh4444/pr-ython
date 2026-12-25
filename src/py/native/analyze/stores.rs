//! Types of what a loop does to lists, dicts and sets by key. These can hold anything: what is
//! no number goes to and from them without native code looking at it.

use super::super::super::ast::{Arg, Expr, Name};
use super::super::super::value::{Dict, DictKind, Map, Value};
use super::super::stores;
use super::{Binding, Elem, FIELDS, Key, Reject, Res, Seq, Ty, Typer, binding, seq_key};

/// A method call that changes a list, dict or set, as a statement.
#[derive(Clone, Copy)]
pub enum Act<'a> {
    Append(&'a Expr),
    Add(&'a Expr),
    Discard(&'a Expr),
    /// `set.remove(key)` or `dict.pop(key)`.
    Remove(&'a Expr),
    /// To the list or set that a dict has for a key: the key, the item, whether the item is
    /// appended, and whether the dict gets an empty list for a missing key.
    Gather {
        key: &'a Expr,
        item: &'a Expr,
        append: bool,
        default: bool,
    },
    Pop,
    /// `dict.popitem()`.
    PopItem,
}

/// Whether evaluating `e` cannot raise an exception.
fn harmless(e: &Expr) -> bool {
    match e {
        Expr::Const(_) | Expr::Name(_) => true,
        Expr::Tuple(parts) | Expr::List(parts) => parts.iter().all(harmless),
        _ => false,
    }
}

/// What a call does, and to which variable.
pub fn act(call: &Expr) -> Option<(&Expr, Act<'_>)> {
    let Expr::Call(f, args, _) = call else { return None };
    let Expr::Attr(object, method) = &**f else { return None };
    let act = match (&*method.id, args.as_slice()) {
        ("append", [Arg::Pos(item)]) => Act::Append(item),
        ("add", [Arg::Pos(item)]) => Act::Add(item),
        ("discard", [Arg::Pos(key)]) | ("pop", [Arg::Pos(key), Arg::Pos(Expr::Const(_))]) => Act::Discard(key),
        ("remove" | "pop", [Arg::Pos(key)]) => Act::Remove(key),
        ("pop", []) => Act::Pop,
        ("popitem", []) => Act::PopItem,
        _ => return None,
    };
    let (item, append) = match act {
        Act::Append(item) => (item, true),
        Act::Add(item) => (item, false),
        _ => return Some((object, act)),
    };
    Some(match &**object {
        Expr::Sub(dict, key) => (dict, Act::Gather { key, item, append, default: false }),
        Expr::Call(f, args, _)
            if append
                && let Expr::Attr(dict, method) = &**f
                && &*method.id == "setdefault"
                && let [Arg::Pos(key), Arg::Pos(Expr::List(items))] = args.as_slice()
                && items.is_empty() =>
        {
            (dict, Act::Gather { key, item, append, default: true })
        }
        _ => (object, act),
    })
}

/// The dict, the key and the default in `dict.get(key, default)`.
pub fn get(call: &Expr) -> Option<(&Expr, &Expr, &Expr)> {
    let Expr::Call(f, args, _) = call else { return None };
    let (Expr::Attr(dict, method), [Arg::Pos(key), Arg::Pos(default)]) = (&**f, args.as_slice()) else { return None };
    (&*method.id == "get").then_some((dict, key, default))
}

impl Seq {
    /// What `value` is to code that only adds to it and goes by keys.
    pub(super) fn loose(value: &Value) -> Option<Self> {
        match value {
            Value::List(_) => Some(Self::Items),
            Value::Dict(_) => Some(Self::Table(None)),
            Value::Set(_) => Some(Self::Set),
            Value::Str(text) if text.is_ascii() => Some(Self::Str),
            _ => None,
        }
    }

    pub const fn is_loose(self) -> bool {
        matches!(self, Self::Items | Self::Table(_))
    }

    /// Whether it is a dict or set that is used by key only.
    pub const fn keyed(self) -> bool {
        matches!(self, Self::Table(_) | Self::Set)
    }
}

/// The type of the first and last value of a dict, or else of its default.
fn value_ty(dict: &Dict) -> Option<Ty> {
    if let Some(ends) = ends(&dict.map) {
        let [first, last] = ends.map(Ty::of);
        return first.filter(|_| first == last);
    }
    match &dict.kind {
        DictKind::Counter => Some(Ty::Int),
        DictKind::Default(Value::Type(kind)) => stores::zero(*kind).as_ref().and_then(Ty::of),
        _ => None,
    }
}

fn ends(map: &Map) -> Option<[&Value; 2]> {
    Some([map.next_from(0)?.2, map.last()?.1])
}

/// Whether a dict may have values of type `ty` only.
pub(super) fn table_fits(dict: &Dict, ty: Option<Ty>) -> bool {
    ty.is_none_or(|ty| ends(&dict.map).is_none_or(|ends| ends.map(Ty::of) == [Some(ty); 2]))
}

impl Typer<'_, '_> {
    /// The list, dict, set or string in a variable, which nothing has to be known of.
    pub(super) fn store_of(&mut self, e: &Expr) -> Res<Seq> {
        self.store_key(e).map(|(_, seq)| seq)
    }

    fn store_key(&mut self, e: &Expr) -> Res<(Key, Seq)> {
        let Expr::Name(name) = e else { return Err(Reject) };
        let Binding::Outer(var) = binding(&self.levels, name.var.get())? else { return Err(Reject) };
        let key = seq_key(var).ok_or(Reject)?;
        if let Some(seq) = self.scope.seqs.get(&key) {
            return Ok((key, *seq));
        }
        if !self.free(key) {
            return Err(Reject);
        }
        let seq = self.w.value(key).and_then(Seq::loose).ok_or(Reject)?;
        self.scope.seqs.insert(key, seq);
        self.changed = true;
        Ok((key, seq))
    }

    /// The type of the values of the dict `e`.
    fn table(&mut self, e: &Expr) -> Res<Option<Ty>> {
        let (key, seq) = self.store_key(e)?;
        match seq {
            Seq::Dict(_, Elem::Num(ty)) | Seq::Table(Some(ty)) => Ok(Some(ty)),
            Seq::Table(None) => {
                let Some(Value::Dict(dict)) = self.w.value(key) else { return Err(Reject) };
                let ty = value_ty(&*dict.try_borrow().map_err(|_| Reject)?);
                if ty.is_some() {
                    self.scope.seqs.insert(key, Seq::Table(ty));
                    self.changed = true;
                }
                Ok(ty)
            }
            _ => Err(Reject),
        }
    }

    pub(super) fn is_table(&mut self, e: &Expr) -> bool {
        matches!(self.store_of(e), Ok(Seq::Dict(..) | Seq::Table(_)))
    }

    /// `dict[key]`.
    pub(super) fn table_item(&mut self, dict: &Expr, key: &Expr) -> Res<Option<Ty>> {
        let ty = self.table(dict)?.ok_or(Reject)?;
        self.thing(key)?;
        Ok(Some(ty))
    }

    /// `dict.get(key, default)`.
    pub(super) fn table_get(&mut self, (dict, key, default): (&Expr, &Expr, &Expr)) -> Res<Option<Ty>> {
        let ty = self.table(dict)?;
        self.thing(key)?;
        match (ty, self.expr(default)?) {
            (Some(a), Some(b)) if a != b => Err(Reject),
            (Some(ty), _) | (None, Some(ty)) if matches!(ty, Ty::Int | Ty::Float | Ty::Bool) => {
                // An empty dict gets values of this type, or the code will not do.
                let (key, seq) = self.store_key(dict)?;
                if seq == Seq::Table(None) {
                    self.scope.seqs.insert(key, Seq::Table(Some(ty)));
                    self.changed = true;
                }
                Ok(Some(ty))
            }
            (None, None) => Ok(None),
            _ => Err(Reject),
        }
    }

    /// `key in container`, for a dict or set.
    pub(super) fn contained(&mut self, key: &Expr, container: &Expr) -> Res<Option<Ty>> {
        match self.store_of(container)? {
            Seq::Dict(..) | Seq::Table(_) | Seq::Set => self.thing(key).map(|()| Some(Ty::Bool)),
            Seq::Items | Seq::List(_) | Seq::Rows(_) | Seq::Str => Err(Reject),
        }
    }

    /// What a variable, an attribute or an item becomes: a [`Self::thing`], or a short list of them.
    pub(super) fn item(&mut self, e: &Expr) -> Res<()> {
        if let Expr::Name(name) = e
            && self.is_line(name)
        {
            return Err(Reject);
        }
        match e {
            Expr::Call(..) if self.attempt(|t| t.creation(e)).is_ok() => Ok(()),
            Expr::List(parts) if parts.len() < FIELDS.saturating_div(2) => {
                parts.iter().try_for_each(|part| self.part(part))
            }
            _ => self.thing(e),
        }
    }

    /// A key: anything that native code can tell the helpers where to find.
    pub(super) fn thing(&mut self, e: &Expr) -> Res<()> {
        match e {
            Expr::Tuple(parts) if (1..FIELDS.saturating_div(2)).contains(&parts.len()) => {
                parts.iter().try_for_each(|part| self.part(part))
            }
            _ => self.part(e),
        }
    }

    pub(super) fn part(&mut self, e: &Expr) -> Res<()> {
        match e {
            Expr::Const(_) => Ok(()),
            Expr::Name(name) => self.name_part(name),
            Expr::Attr(..) => self.attribute(e).map(drop),
            Expr::Sub(..) => self.whole(e).map(drop),
            _ => self.expr(e).map(drop),
        }
    }

    /// Whether an attribute or an item is anything but a number that the region computes with.
    pub(super) fn whole(&mut self, e: &Expr) -> Res<bool> {
        match e {
            Expr::Sub(..) if !self.is_item(e) && self.attempt(|t| t.expr(e)).is_ok() => Ok(false),
            Expr::Attr(..) | Expr::Sub(..) => Ok(self.attribute(e)? == Elem::Any),
            _ => Ok(false),
        }
    }

    fn name_part(&mut self, name: &Name) -> Res<()> {
        // A line is a span, not a value. Using it as a dict or set key stays in the interpreter,
        // whose inline counter is faster than a compiled call per line.
        if self.is_line(name) {
            return Err(Reject);
        }
        let var = match binding(&self.levels, name.var.get())? {
            Binding::Item(_) => return Ok(()),
            Binding::Outer(var) => var,
        };
        let Some(key) = self.key_of(var) else { return Ok(()) };
        if self.scope.kept.contains(&key) || self.scope.seqs.contains_key(&key) {
            return Ok(());
        }
        if self.load(name).is_ok() { Ok(()) } else { self.keep_key(key) }
    }

    /// A statement that changes a list, dict or set: the call in it.
    pub(super) fn act(&mut self, call: &Expr) -> Res<()> {
        let (object, act) = act(call).filter(|_| self.scope.is_loop).ok_or(Reject)?;
        if matches!(act, Act::Pop) && self.list(object).is_ok() {
            return Ok(());
        }
        match (act, self.store_of(object)?) {
            (Act::Append(item), Seq::Items | Seq::List(_) | Seq::Rows(_)) => self.item(item),
            (Act::Add(key) | Act::Discard(key) | Act::Remove(key), Seq::Set) => match method(call) {
                Some("pop") => Err(Reject),
                _ => self.thing(key),
            },
            (Act::Discard(key) | Act::Remove(key), Seq::Dict(..) | Seq::Table(_)) if method(call) == Some("pop") => {
                self.thing(key)
            }
            (Act::Pop, Seq::Set) | (Act::PopItem, Seq::Dict(..) | Seq::Table(_)) => Ok(()),
            // The item comes after the list it goes into is found, so it must not fail first.
            (Act::Gather { key, item, .. }, Seq::Dict(..) | Seq::Table(_)) if harmless(item) => {
                self.thing(key)?;
                self.item(item)
            }
            _ => Err(Reject),
        }
    }

    /// `list.pop()` on its own on the right side of an assignment.
    pub(super) fn popped(&mut self, value: &Expr) -> Option<Res<Ty>> {
        let Some((list, Act::Pop)) = act(value) else { return None };
        Some(if self.scope.is_loop { self.list(list) } else { Err(Reject) })
    }

    /// `dict[key] = value`, where `ty` is that of the value if it is a number.
    pub(super) fn table_set(&mut self, dict: &Expr, key: &Expr) -> Res<()> {
        if self.is_table(dict) { self.thing(key) } else { Err(Reject) }
    }
}

/// The name of the method that `call` calls.
pub fn method(call: &Expr) -> Option<&str> {
    let Expr::Call(f, ..) = call else { return None };
    if let Expr::Attr(_, method) = &**f { Some(&method.id) } else { None }
}
