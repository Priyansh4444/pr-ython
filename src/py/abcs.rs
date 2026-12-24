//! `collections.abc`: the abstract classes of collections, which builtin types belong to without
//! inheriting from them, and other classes by having the right methods.

use super::attrs::{AttrMap, intern};
use super::builtins::Kw;
use super::interp::{Interp, Iter, R, unsupported};
use super::named::Layout;
use super::objects::{Obj, ViewKind};
use super::value::{ClassObj, TypeKind, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// What a class of `collections.abc` is.
struct Spec {
    name: &'static str,
    bases: &'static [&'static str],
    abstracts: &'static [&'static str],
    /// The methods it gives, among them those that were abstract in a base.
    mixins: &'static [&'static str],
    /// The methods that make a class one of it without inheriting, if any do.
    hook: &'static [&'static str],
}

const fn spec(
    name: &'static str,
    bases: &'static [&'static str],
    abstracts: &'static [&'static str],
    mixins: &'static [&'static str],
    hook: &'static [&'static str],
) -> Spec {
    Spec { name, bases, abstracts, mixins, hook }
}

#[rustfmt::skip]
const SPECS: &[Spec] = &[
    spec("Hashable", &[], &["__hash__"], &[], &["__hash__"]),
    spec("Awaitable", &[], &["__await__"], &[], &["__await__"]),
    spec("Coroutine", &["Awaitable"], &["send", "throw"], &["close"], &["__await__", "send", "throw", "close"]),
    spec("AsyncIterable", &[], &["__aiter__"], &[], &["__aiter__"]),
    spec("AsyncIterator", &["AsyncIterable"], &["__anext__"], &["__aiter__"], &["__anext__", "__aiter__"]),
    spec("AsyncGenerator", &["AsyncIterator"], &["asend", "athrow"], &["__anext__", "aclose"],
        &["__aiter__", "__anext__", "asend", "athrow", "aclose"]),
    spec("Iterable", &[], &["__iter__"], &[], &["__iter__"]),
    spec("Iterator", &["Iterable"], &["__next__"], &["__iter__"], &["__iter__", "__next__"]),
    spec("Reversible", &["Iterable"], &["__reversed__"], &[], &["__reversed__", "__iter__"]),
    spec("Generator", &["Iterator"], &["send", "throw"], &["__next__", "close"],
        &["__iter__", "__next__", "send", "throw", "close"]),
    spec("Sized", &[], &["__len__"], &[], &["__len__"]),
    spec("Container", &[], &["__contains__"], &[], &["__contains__"]),
    spec("Collection", &["Sized", "Iterable", "Container"], &[], &[], &["__len__", "__iter__", "__contains__"]),
    spec("Buffer", &[], &["__buffer__"], &[], &["__buffer__"]),
    spec("Callable", &[], &["__call__"], &[], &["__call__"]),
    spec("Set", &["Collection"], &[], &["__le__", "__lt__", "__gt__", "__ge__", "__eq__", "__and__", "__or__",
        "__sub__", "__xor__", "isdisjoint"], &[]),
    spec("MutableSet", &["Set"], &["add", "discard"], &["remove", "pop", "clear"], &[]),
    spec("Mapping", &["Collection"], &["__getitem__"], &["get", "__contains__", "keys", "items", "values",
        "__eq__"], &[]),
    spec("MappingView", &["Sized"], &[], &["__init__", "__len__", "__repr__"], &[]),
    spec("KeysView", &["MappingView", "Set"], &[], &["__contains__", "__iter__"], &[]),
    spec("ItemsView", &["MappingView", "Set"], &[], &["__contains__", "__iter__"], &[]),
    spec("ValuesView", &["MappingView", "Collection"], &[], &["__contains__", "__iter__"], &[]),
    spec("MutableMapping", &["Mapping"], &["__setitem__", "__delitem__"], &["pop", "popitem", "clear", "update",
        "setdefault"], &[]),
    spec("Sequence", &["Reversible", "Collection"], &["__getitem__", "__len__"], &["__iter__", "__contains__",
        "__reversed__", "index", "count"], &[]),
    spec("MutableSequence", &["Sequence"], &["__setitem__", "__delitem__", "insert"], &["append", "clear",
        "reverse", "extend", "pop", "remove", "__iadd__"], &[]),
];

/// The classes whose methods come from `CPython`'s source once a program derives from one.
pub const MIXINS: &[&str] = &[
    "Set",
    "MutableSet",
    "Mapping",
    "MappingView",
    "KeysView",
    "ItemsView",
    "ValuesView",
    "MutableMapping",
    "Sequence",
    "MutableSequence",
];

/// What stands before their source, in its first line.
const PRELUDE: &str = "import sys; from abc import abstractmethod; \
                       from collections.abc import Collection, Iterable, Reversible, Sized";

/// The classes a program may derive its own from that have no methods to give but `__iter__`.
const BASES: &[&str] = &[
    "Hashable",
    "Awaitable",
    "AsyncIterable",
    "Iterable",
    "Iterator",
    "Reversible",
    "Sized",
    "Container",
    "Collection",
    "Buffer",
    "Callable",
];

const UNKNOWN: Spec = spec("", &[], &[], &[], &[]);

pub const ABSTRACT: &str = "collections.abc.abstract";
const MIXIN: &str = "collections.abc.mixin";

thread_local! {
    static CLASSES: RefCell<Vec<Rc<ClassObj>>> = const { RefCell::new(Vec::new()) };
    /// Whether the classes have the methods of `MIXINS`, or are about to.
    static COMPLETE: Cell<bool> = const { Cell::new(false) };
}

/// The class of `collections.abc` with this name.
pub fn class(name: &str) -> Value {
    Value::Class(abstract_class(name))
}

fn abstract_class(name: &str) -> Rc<ClassObj> {
    let known = CLASSES.with_borrow(|classes| classes.iter().find(|class| *class.name == *name).cloned());
    if let Some(class) = known {
        return class;
    }
    let spec = SPECS.iter().find(|spec| spec.name == name).unwrap_or(&UNKNOWN);
    let bases: Vec<_> = spec.bases.iter().map(|base| abstract_class(base)).collect();
    let mut dict = AttrMap::default();
    for method in spec.abstracts {
        dict.insert(&intern(method), Value::Builtin(&ABSTRACT));
    }
    for method in spec.mixins {
        let value = if *method == "__iter__" && name == "Iterator" {
            Value::Builtin(&"collections.abc.__iter__")
        } else {
            Value::Builtin(&MIXIN)
        };
        dict.insert(&intern(method), value);
    }
    let mro = super::classes::resolution_order(&bases).unwrap_or_default();
    let name = intern(spec.name);
    let mut class = ClassObj::new(name.clone(), "collections.abc", Some(name), mro, dict, Layout::Object);
    let slot = spec.name.ends_with("View").then(|| intern("_mapping"));
    super::slots::restrict(&class, slot.into_iter().collect());
    super::abc::set_abstracts(&mut class, &bases);
    let class = Rc::new(class);
    CLASSES.with_borrow_mut(|classes| classes.push(class.clone()));
    class
}

/// The functions that classes of `collections.abc` give.
pub fn function(name: &str, args: &[Value], kw: &Kw) -> R<Value> {
    match (name, args) {
        ("__iter__", [receiver]) if kw.is_empty() => Ok(receiver.clone()),
        _ => unsupported("a method of a class of collections.abc"),
    }
}

/// Fails for a class a program may not derive its own from natively.
pub fn check_base(interp: &mut Interp, base: &ClassObj) -> R<()> {
    if base.module != "collections.abc" || BASES.contains(&&*base.name) {
        return Ok(());
    }
    if !MIXINS.contains(&&*base.name) {
        return unsupported(format!("subclassing collections.abc.{}", base.name));
    }
    if COMPLETE.replace(true) {
        return Ok(());
    }
    interp.run_mixins(MIXINS, |name, source| {
        let class = abstract_class(name);
        class.complete(source.dict.borrow().keys().cloned().zip(source.dict.borrow().values().cloned()));
        super::classes::own_methods(&class);
        Value::Class(class)
    })
}

/// The part of the source of `collections.abc` that defines `MIXINS`, each line where it is there.
pub fn mixin_source(source: &str) -> String {
    let mut out = PRELUDE.to_string();
    let mut inside = false;
    for line in source.lines().skip(1) {
        out.push('\n');
        if !line.is_empty() && !line.starts_with(' ') {
            let name = line.strip_prefix("class ").and_then(|class| class.split_once('('));
            inside = name.is_some_and(|(name, _)| MIXINS.contains(&name));
        }
        // Not what only concerns the type objects of C.
        let shown = ["    __slots__ = ", "    __abc_tpflags__ = ", "    __class_getitem__ = "];
        if inside && !shown.iter().any(|start| line.starts_with(start)) {
            // A list is as unlike all else as an `object()`.
            out.push_str(line.strip_suffix(" = object()").unwrap_or(line));
            if line.ends_with(" = object()") {
                out.push_str(" = []");
            }
        }
    }
    out
}

/// Whether the value is a class of the library that takes any types in brackets.
pub fn is_generic(class: &Value) -> bool {
    match class {
        Value::Type(kind) => {
            use TypeKind::{DefaultDict, Deque, Dict, FrozenSet, List, OrderedDict, Set, Tuple};
            matches!(kind, List | Tuple | Dict | Set | FrozenSet | DefaultDict | OrderedDict | Deque)
        }
        Value::Class(class) => {
            class.module == "collections.abc" && !matches!(&*class.name, "Hashable" | "Sized" | "Buffer" | "Callable")
        }
        _ => false,
    }
}

/// Whether the patterns of a `match` statement see a mapping or sequence in instances of the class.
pub fn matches_parts(class: &ClassObj) -> bool {
    derives(class, &["Mapping", "Sequence"])
}

/// Whether this is an instance of a class of the program that is a `Mapping`.
pub fn is_mapping(value: &Value) -> bool {
    matches!(value, Value::Instance(instance) if derives(&instance.class, &["Mapping"]))
}

fn derives(class: &ClassObj, names: &[&str]) -> bool {
    class.mro.iter().any(|base| base.module == "collections.abc" && names.contains(&&*base.name))
}

/// Whether the class has the methods that make it a subclass of `abc` without inheriting.
fn has_methods(class: &ClassObj, abc: &ClassObj) -> R<bool> {
    let Some(spec) = SPECS.iter().find(|spec| *spec.name == *abc.name) else { return Ok(false) };
    if spec.name == "Hashable" {
        return unsupported("issubclass of a class with Hashable");
    }
    Ok(!spec.hook.is_empty()
        && spec.hook.iter().all(|method| class.lookup(method).is_some_and(|value| !matches!(value, Value::None))))
}

/// `isinstance(value, abc)` where `abc` is a class of `collections.abc`.
pub fn isinstance(value: &Value, abc: &Rc<ClassObj>) -> R<bool> {
    if super::classes::isinstance_class(value, abc) {
        return Ok(true);
    }
    let name = &*abc.name;
    match value {
        _ if super::enums::is_member(value) => unsupported("isinstance of an enum member with collections.abc"),
        Value::Instance(_) if name == "Hashable" => Ok(super::value::is_hashable(value)),
        Value::Instance(instance) => has_methods(&instance.class, abc),
        Value::Exc(error) => match &error.class {
            Some(class) if name != "Hashable" => has_methods(class, abc),
            _ => Ok(name == "Hashable"),
        },
        Value::Tuple(items)
            if let Some(class) = items.class()
                && name != "Hashable" =>
        {
            Ok(builtin(TypeKind::Tuple, name) || has_methods(class, abc)?)
        }
        Value::Class(class) if matches!(class.layout, Layout::Enum(_)) => Ok(matches!(
            name,
            "Hashable" | "Callable" | "Iterable" | "Reversible" | "Sized" | "Container" | "Collection"
        )),
        Value::Class(_) | Value::Type(_) | Value::ExcType(_) | Value::Func(_) | Value::Bound(_) | Value::Method(_) => {
            Ok(matches!(name, "Hashable" | "Callable"))
        }
        Value::Builtin(_) if super::builtins::callable(value) => Ok(matches!(name, "Hashable" | "Callable")),
        Value::Module(_) => Ok(name == "Hashable"),
        Value::Iter(iter) => {
            let iter = iter.borrow();
            if matches!(&*iter, Iter::User(_)) {
                return unsupported("isinstance of this iterator with collections.abc");
            }
            Ok(matches!(name, "Hashable" | "Iterable" | "Iterator")
                || name == "Generator" && iter.type_name() == "generator")
        }
        Value::Obj(_) if super::builtins::callable(value) => Ok(matches!(name, "Hashable" | "Callable")),
        Value::Obj(object) => object_is(object, name),
        _ => super::builtins::builtin_type(value).map_or_else(
            || unsupported("isinstance of this object with collections.abc"),
            |kind| Ok(builtin(kind, name)),
        ),
    }
}

fn object_is(object: &Obj, name: &str) -> R<bool> {
    Ok(match object {
        Obj::DictView(kind, _) => {
            let view = match kind {
                ViewKind::Keys => "KeysView",
                ViewKind::Values => "ValuesView",
                ViewKind::Items => "ItemsView",
            };
            let set = *kind != ViewKind::Values && name == "Set";
            set || matches!(name, "Iterable" | "Reversible" | "Sized" | "Container" | "Collection" | "MappingView")
                || name == view
                || name == "Hashable" && *kind == ViewKind::Values
        }
        Obj::Deque(_) => builtin(TypeKind::List, name),
        Obj::ByteArray(_) => builtin(TypeKind::List, name) || name == "Buffer",
        Obj::File(_) | Obj::Stream(_) => matches!(name, "Hashable" | "Iterable" | "Iterator"),
        Obj::Path(_) | Obj::Time(_) | Obj::Pattern(_) | Obj::Match(_) => name == "Hashable",
        _ => return unsupported("isinstance of this object with collections.abc"),
    })
}

/// Whether instances of a builtin type belong to the class of `collections.abc` with this name.
fn builtin(kind: TypeKind, name: &str) -> bool {
    use TypeKind::{Bytes, Counter, DefaultDict, Dict, FrozenSet, List, OrderedDict, Range, Set, Str, Tuple};
    let collection = matches!(name, "Iterable" | "Sized" | "Container" | "Collection");
    match kind {
        Str | Tuple | Range | Bytes => {
            collection || matches!(name, "Hashable" | "Reversible" | "Sequence") || kind == Bytes && name == "Buffer"
        }
        List => collection || matches!(name, "Reversible" | "Sequence" | "MutableSequence"),
        Dict | DefaultDict | Counter | OrderedDict => {
            collection || matches!(name, "Reversible" | "Mapping" | "MutableMapping")
        }
        Set => collection || matches!(name, "Set" | "MutableSet"),
        FrozenSet => collection || matches!(name, "Set" | "Hashable"),
        TypeKind::ByteArray | TypeKind::Deque => {
            collection
                || matches!(name, "Reversible" | "Sequence" | "MutableSequence")
                || kind == TypeKind::ByteArray && name == "Buffer"
        }
        _ => name == "Hashable",
    }
}

/// `issubclass(class, abc)` where `abc` is a class of `collections.abc`.
pub fn issubclass(class: &Value, abc: &Rc<ClassObj>) -> R<bool> {
    match class {
        Value::Class(class) if class.is_subclass(abc) => Ok(true),
        Value::Class(class) if matches!(class.layout, Layout::Object) && class.exc_base.is_none() => {
            has_methods(class, abc)
        }
        Value::Type(kind) => Ok(builtin(*kind, &abc.name)),
        _ => unsupported("issubclass of this class with collections.abc"),
    }
}
