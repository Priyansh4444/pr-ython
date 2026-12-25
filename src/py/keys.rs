//! Objects whose class says how to hash them, as keys. Looking for a key runs no code, so what
//! those methods answer is found out before: objects that are equal get the same number, which the
//! hash table then compares. `CPython` asks only when it comes across an equal hash in one table,
//! so this holds as long as nobody can tell how often `__hash__` and `__eq__` run.

use super::ast::{Arg, CmpOp, Expr, FuncDef, Stmt, StmtKind};
use super::attrs::is_special;
use super::identity;
use super::interp::{Ex, Interp, R, unsupported};
use super::objects::Obj;
use super::value::hash::of;
use super::value::{
    ClassObj, DataclassMethod, Instance, Key, KeyRef, Value, is_hashable, mark_unreproducible, same_or_eq,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

/// How deep methods that `__eq__` and `__hash__` call may call others.
const DEPTH: usize = 4;
/// Functions that only look at their arguments.
#[rustfmt::skip]
const LOOKING: [&str; 17] = [
    "abs", "bool", "float", "frozenset", "getattr", "hash", "id", "int", "isinstance", "issubclass", "len", "round",
    "sorted", "str", "super", "tuple", "type",
];
/// Methods of text and numbers, which change nothing.
#[rustfmt::skip]
const PLAIN: [&str; 9] =
    ["casefold", "is_integer", "lower", "lstrip", "replace", "rstrip", "strip", "title", "upper"];

thread_local! {
    static KNOWN: RefCell<Known> = RefCell::default();
    /// Whether some `__eq__` or `__hash__` may do more than answer.
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
}

/// What stands for an object among keys.
#[derive(Clone, Copy, Debug)]
pub struct Identity {
    pub hash: u64,
    /// The same for all equal objects.
    pub number: u64,
    /// Whether the hash may differ between runs of `CPython`.
    pub seeded: bool,
}

/// The objects that were keys, by their hash.
#[derive(Default)]
struct Known {
    objects: HashMap<u64, Vec<Alike>>,
    numbers: u64,
    /// How many hashes there may be before forgetting those of objects that are gone.
    limit: usize,
}

/// Equal objects. The last of them that is still there speaks for all.
struct Alike {
    number: u64,
    objects: Vec<Weak<Instance>>,
}

impl Alike {
    fn object(&mut self) -> Option<Rc<Instance>> {
        while let Some(last) = self.objects.last() {
            if let Some(object) = last.upgrade() {
                return Some(object);
            }
            self.objects.pop();
        }
        None
    }
}

impl Known {
    /// An object of each kind that has this hash.
    fn with_hash(&mut self, hash: u64) -> Vec<(u64, Rc<Instance>)> {
        let Some(kinds) = self.objects.get_mut(&hash) else { return Vec::new() };
        let found: Vec<_> = kinds.iter_mut().filter_map(|alike| Some((alike.number, alike.object()?))).collect();
        kinds.retain(|alike| !alike.objects.is_empty());
        found
    }

    /// Notes a new object, which equals those with this number, if any.
    fn add(&mut self, hash: u64, number: Option<u64>, object: &Rc<Instance>) -> u64 {
        if self.objects.len() > self.limit {
            self.objects.retain(|_, kinds| kinds.iter_mut().any(|alike| alike.object().is_some()));
            self.limit = self.objects.len().saturating_mul(2).max(1024);
        }
        let kinds = self.objects.entry(hash).or_default();
        let number = number.unwrap_or_else(|| {
            self.numbers = self.numbers.wrapping_add(1);
            self.numbers
        });
        let object = Rc::downgrade(object);
        match kinds.iter_mut().find(|alike| alike.number == number) {
            Some(alike) => alike.objects.push(object),
            None => kinds.push(Alike { number, objects: vec![object] }),
        }
        number
    }
}

/// Where the hash of a class's instances comes from.
pub enum Hashing {
    Address,
    Never,
    /// Its method, or else its fields.
    Code(Option<Value>),
}

#[inline]
pub fn hashing(class: &ClassObj) -> Hashing {
    if !class.has_special("__hash__") && !class.has_special("__eq__") && class.dataclass.borrow().is_none() {
        return Hashing::Address;
    }
    unusual_hashing(class)
}

/// A class that says what is equal but not how to hash it takes away what it inherits.
fn unusual_hashing(class: &ClassObj) -> Hashing {
    let own = |class: &ClassObj| {
        let attributes = class.dict.borrow();
        match attributes.get("__hash__") {
            Some(Value::None) => return Some(Hashing::Never),
            Some(method) => return Some(Hashing::Code(Some(method.clone()))),
            None => {}
        }
        match class.dataclass_info() {
            Some(info) if info.generates(DataclassMethod::Hash) => Some(Hashing::Code(None)),
            Some(info) if info.generates(DataclassMethod::Eq) => Some(Hashing::Never),
            _ => attributes.contains_key("__eq__").then_some(Hashing::Never),
        }
    };
    own(class).or_else(|| class.mro.iter().find_map(|base| own(base))).unwrap_or(Hashing::Address)
}

/// The error about a value that cannot have this role.
pub fn unfit(value: &Value, role: &str) -> Ex {
    let (owner, kind) = (value.type_name(), identity::unhashable(value).type_name());
    Interp::type_error(format!("cannot use '{owner}' as a {role} (unhashable type: '{kind}')"))
}

impl Interp {
    /// The value as the key of a dict.
    pub fn key(&mut self, value: Value) -> R<Key> {
        if matches!(value, Value::Iter(_)) {
            return unsupported("hashing an iterator");
        }
        self.identify(&value)?;
        if is_hashable(&value) { Ok(Key(value)) } else { Err(unfit(&value, "dict key")) }
    }

    /// As `key`, where the error does not say what the value is for.
    pub fn hashed(&mut self, value: Value) -> R<Key> {
        if matches!(value, Value::Iter(_)) || is_hashable(&value) {
            return self.key(value);
        }
        Err(Self::type_error(format!("unhashable type: '{}'", identity::unhashable(&value).type_name())))
    }

    /// As `key`, for an element of a set.
    pub fn element(&mut self, value: Value) -> R<Key> {
        if matches!(value, Value::Iter(_)) {
            return unsupported("hashing an iterator");
        }
        self.identify(&value)?;
        if is_hashable(&value) { Ok(Key(value)) } else { Err(unfit(&value, "set element")) }
    }

    /// The value as a key to look up in a dict or a set.
    pub(super) fn key_ref<'a>(&mut self, value: &'a Value, role: &str) -> R<KeyRef<'a>> {
        self.identify(value)?;
        match value {
            Value::Iter(_) => unsupported("hashing an iterator"),
            _ if is_hashable(value) => Ok(KeyRef(value)),
            _ => Err(unfit(value, role)),
        }
    }

    /// Finds out what the objects in a key stand for.
    #[inline]
    pub(super) fn identify(&mut self, value: &Value) -> R<()> {
        match value {
            Value::Instance(object) => match hashing(&object.class) {
                Hashing::Code(method) => self.identify_object(value, object, method),
                _ => Ok(()),
            },
            Value::Tuple(items) => items.iter().try_for_each(|item| self.identify(item)),
            _ => Ok(()),
        }
    }

    #[inline(never)]
    fn identify_object(&mut self, value: &Value, object: &Rc<Instance>, method: Option<Value>) -> R<()> {
        if ACTIVE.get() {
            return unsupported("a key whose __hash__ or __eq__ does more than answer");
        }
        let (hash, seeded) = identity::watched(|| self.object_hash(value, object, method))?;
        let mut number = None;
        for (known, other) in KNOWN.with_borrow_mut(|known| known.with_hash(hash)) {
            if Rc::ptr_eq(&other, object) || self.equal_objects(&Value::Instance(other), value)? {
                if number.is_some() {
                    return unsupported("a key that equals two others");
                }
                number = Some(known);
            }
        }
        let before = object.dict.borrow().identity();
        match before {
            Some(before) if before.hash == hash && Some(before.number) == number => Ok(()),
            // Tables that have it would not find it again.
            Some(_) => unsupported("a key that has changed"),
            None => {
                let number = KNOWN.with_borrow_mut(|known| known.add(hash, number, object));
                object.dict.borrow_mut().identify(Identity { hash, number, seeded });
                Ok(())
            }
        }
    }

    fn equal_objects(&mut self, a: &Value, b: &Value) -> R<bool> {
        super::classes::rich_compare(self, CmpOp::Eq, a, b).map_err(|error| match error {
            Ex::Py(_) => Ex::Unsupported("an error in an __eq__ of a key".into()),
            error @ Ex::Unsupported(_) => error,
        })
    }

    /// What `hash()` returns for an object that has a method for it, or a frozen dataclass.
    pub(super) fn object_hash(&mut self, value: &Value, object: &Rc<Instance>, method: Option<Value>) -> R<u64> {
        let Some(method) = method else {
            let fields = super::classes::compared_fields(self, value, object)?;
            return identity::hash(self, &Value::tuple(fields)).map(i64::cast_unsigned);
        };
        let Value::Func(function) = method else { return unsupported("a __hash__ that is no function") };
        match self.invoke(&function, Some(value.clone()), [], Vec::new())? {
            Value::Int(-1) => Ok((-2_i64).cast_unsigned()),
            Value::Int(hash) => Ok(hash.cast_unsigned()),
            hash @ Value::BigInt(_) => identity::hash(self, &hash).map(i64::cast_unsigned),
            Value::Bool(flag) => Ok(flag.into()),
            _ => Err(Self::type_error("__hash__ method should return an integer")),
        }
    }
}

/// Whether two keys are the same one to a hash table.
#[inline]
pub fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Tuple(a), Value::Tuple(b)) => same_items(a, b),
        (Value::Instance(_), _) | (_, Value::Instance(_)) => a.is(b) || same_object(a, b),
        _ => same_or_eq(a, b),
    }
}

pub fn same_items(a: &[Value], b: &[Value]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
}

#[inline(never)]
fn same_object(a: &Value, b: &Value) -> bool {
    if let Some((a, b)) = super::enums::plain_pair(a, b) {
        return same_or_eq(&a, &b);
    }
    let identity = |value: &Value| match value {
        Value::Instance(object) => object.dict.borrow().identity(),
        _ => None,
    };
    let (known, other) = match (identity(a), identity(b)) {
        (Some(a), Some(b)) => return a.number == b.number,
        (Some(known), None) => (known, b),
        (None, Some(known)) => (known, a),
        (None, None) => return false,
    };
    if of(other) == known.hash {
        mark_unreproducible("a key that is compared with one of another kind");
    }
    false
}

/// Notes whether the methods of a new class that say what is equal do more than that.
pub fn check(class: &Rc<ClassObj>) {
    let answers = |name| match class.dict.borrow().get(name) {
        Some(Value::Func(function)) => Looking { class, depth: 0 }.function(&function.def),
        Some(Value::None) | None => true,
        _ => false,
    };
    if !answers("__eq__") || !answers("__hash__") {
        ACTIVE.set(true);
    }
}

/// Goes through a function that must do nothing but look at things and answer.
#[derive(Clone, Copy)]
struct Looking<'a> {
    class: &'a ClassObj,
    depth: usize,
}

impl Looking<'_> {
    /// A function that is not parsed yet is one of `CPython`'s library, which has no other.
    fn function(self, def: &FuncDef) -> bool {
        self.depth < DEPTH && !def.generator && self.block(&def.body)
    }

    fn block(self, body: &[Stmt]) -> bool {
        body.iter().all(|stmt| match &stmt.kind {
            StmtKind::Expr(Expr::Const(_)) | StmtKind::Pass => true,
            StmtKind::Return(value) => value.as_ref().is_none_or(|value| self.expr(value)),
            StmtKind::If(test, body, orelse) => self.expr(test) && self.block(body) && self.block(orelse),
            _ => false,
        })
    }

    fn all<'e>(self, exprs: impl IntoIterator<Item = &'e Expr>) -> bool {
        exprs.into_iter().all(|expr| self.expr(expr))
    }

    fn expr(self, expr: &Expr) -> bool {
        match expr {
            Expr::Const(_) | Expr::Name(_) => true,
            Expr::Attr(object, name) => self.expr(object) && self.attribute(&name.id),
            Expr::Tuple(items) | Expr::List(items) => self.all(items),
            Expr::Unary(_, item) => self.expr(item),
            Expr::Bin(_, left, right) | Expr::And(left, right) | Expr::Or(left, right) | Expr::Sub(left, right) => {
                self.expr(left) && self.expr(right)
            }
            Expr::Compare(first, rest) => self.expr(first) && self.all(rest.iter().map(|(_, right)| right)),
            Expr::IfExp(test, then, other) => self.expr(test) && self.expr(then) && self.expr(other),
            Expr::Call(function, args, _) => {
                self.callee(function) && args.iter().all(|arg| matches!(arg, Arg::Pos(arg) if self.expr(arg)))
            }
            _ => false,
        }
    }

    fn callee(self, function: &Expr) -> bool {
        match function {
            Expr::Name(name) => LOOKING.contains(&&*name.id),
            Expr::Attr(object, name) => {
                self.expr(object)
                    && (is_special(&name.id) || PLAIN.contains(&&*name.id) || self.class.lookup(&name.id).is_some())
                    && self.attribute(&name.id)
            }
            _ => false,
        }
    }

    /// A property, or a method that is called. What an object has itself is only read.
    fn attribute(self, name: &str) -> bool {
        let inner = Self { depth: self.depth.saturating_add(1), ..self };
        match self.class.lookup(name) {
            Some(Value::Func(function)) => is_special(name) || inner.function(&function.def),
            Some(Value::Obj(object)) => {
                matches!(&*object, Obj::Property(Value::Func(getter), _) if inner.function(&getter.def))
            }
            _ => true,
        }
    }
}
