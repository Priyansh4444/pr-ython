//! User-defined classes: definition, instantiation, attribute lookup, special methods,
//! exceptions subclasses, `super()`, and dataclasses.

use super::ast::{BinOp, ClassDef, CmpOp, Expr};
use super::attrs::{AttrMap, AttrName, intern, is_special};
use super::builtins::{Kw, no_kw, take_kw};
use super::interp::{Ex, Flow, Frame, Interp, R, unsupported};
use super::named::Layout;
use super::objects::{Obj, ViewKind};
use super::shared::Text;
use super::value::{
    ClassObj, DataclassField, DataclassInfo, DataclassMethod, Dict, DictKind, ExcKind, ExcObj, Function, Generated,
    Hasher64, Instance, Key, KeyRef, Map, TypeKind, Value, py_eq, repr_separator,
};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

/// Special methods whose semantics the runtime does not model.
#[rustfmt::skip]
const UNMODELED: &[&str] = &[
    "__aenter__", "__aexit__", "__aiter__", "__anext__", "__await__", "__del__", "__delattr__", "__delete__", "__dir__", 
    "__get__", "__getattribute__", "__init_subclass__", "__instancecheck__", "__length_hint__",
    "__missing__",
    "__set__", "__set_name__", "__subclasscheck__",
];

/// Those it models for objects alone, not for exceptions, enumerations and the like.
const OF_OBJECTS: &[&str] = &[
    "__abs__",
    "__ceil__",
    "__copy__",
    "__deepcopy__",
    "__float__",
    "__floor__",
    "__format__",
    "__getstate__",
    "__hash__",
    "__int__",
    "__invert__",
    "__neg__",
    "__new__",
    "__pos__",
    "__post_init__",
    "__reduce__",
    "__reduce_ex__",
    "__round__",
    "__setattr__",
    "__setstate__",
    "__slots__",
    "__trunc__",
];

pub const fn not_implemented() -> Value {
    Value::Builtin(&"NotImplemented")
}

pub fn is_not_implemented(v: &Value) -> bool {
    matches!(*v, Value::Builtin(&"NotImplemented"))
}

// ------------------------------------------------------------------ definition

fn c3_merge(seqs: &[Vec<Rc<ClassObj>>]) -> Option<Vec<Rc<ClassObj>>> {
    let mut seqs: Vec<_> = seqs.iter().map(Vec::as_slice).collect();
    let mut out = Vec::new();
    while !seqs.is_empty() {
        seqs.retain(|seq| !seq.is_empty());
        if seqs.is_empty() {
            break;
        }
        let candidate = seqs
            .iter()
            .filter_map(|seq| seq.first())
            .find(|head| !seqs.iter().any(|seq| seq.iter().skip(1).any(|class| Rc::ptr_eq(class, head))))?;
        for seq in &mut seqs {
            if let Some((head, tail)) = seq.split_first()
                && Rc::ptr_eq(head, candidate)
            {
                *seq = tail;
            }
        }
        out.push(candidate.clone());
    }
    Some(out)
}

pub fn define_class(interp: &mut Interp, def: &Rc<ClassDef>, f: &mut Frame) -> R<Value> {
    let mut decorators = Vec::with_capacity(def.decorators.len());
    for d in &def.decorators {
        decorators.push(interp.eval(d, f)?);
    }
    let given = def.bases.iter().map(|base| base_class(interp, base, f)).collect::<R<Vec<_>>>()?;
    let mut keywords = Vec::with_capacity(def.keywords.len());
    for (name, value) in &def.keywords {
        keywords.push((name.clone(), interp.eval(value, f)?));
    }
    let abstract_base = super::abc::metaclass(&given, &keywords)?;
    let extends_enum = |base: &Value| matches!(base, Value::Class(class) if matches!(class.layout, Layout::Enum(_)));
    let mut value = if given.iter().any(extends_enum) {
        if abstract_base {
            return unsupported("an enum with the metaclass ABCMeta");
        }
        super::enums::define(interp, def, f, given)?
    } else {
        define_object(interp, def, f, given, abstract_base)?
    };
    for d in decorators.into_iter().rev() {
        value = interp.call(d, vec![value], Vec::new())?;
    }
    if let Value::Class(class) = &value
        && class.dataclass_info().is_none()
        && class.mro.iter().any(|base| base.dataclass_info().is_some())
    {
        return unsupported("inheriting the methods generated for a dataclass");
    }
    Ok(value)
}

/// One of the bases of a `class` statement. `Mapping[str, int]` stands for `Mapping`.
fn base_class(interp: &mut Interp, base: &Expr, f: &mut Frame) -> R<Value> {
    let Expr::Sub(object, index) = base else { return interp.eval(base, f) };
    let origin = interp.eval(object, f)?;
    if super::abcs::is_generic(&origin) {
        type_argument(interp, index, f)?;
        return Ok(origin);
    }
    let index = interp.eval(index, f)?;
    interp.get_item(&origin, &index)
}

/// Evaluates what a generic class of the library is subscripted with, but for the result.
fn type_argument(interp: &mut Interp, argument: &Expr, f: &mut Frame) -> R<()> {
    match argument {
        Expr::Tuple(items) | Expr::List(items) => items.iter().try_for_each(|item| type_argument(interp, item, f)),
        Expr::Sub(object, index) if matches!(**object, Expr::Name(_)) => {
            let origin = interp.eval(object, f)?;
            if !super::abcs::is_generic(&origin) {
                return unsupported("a generic class as a type argument");
            }
            type_argument(interp, index, f)
        }
        _ => interp.eval(argument, f).map(|_| ()),
    }
}

/// The method resolution order of a class with these bases, without itself.
pub fn resolution_order(bases: &[Rc<ClassObj>]) -> Option<Vec<Rc<ClassObj>>> {
    let order = |base: &Rc<ClassObj>| std::iter::once(base).chain(&base.mro).cloned().collect();
    let mut seqs: Vec<Vec<Rc<ClassObj>>> = bases.iter().map(order).collect();
    seqs.push(bases.to_vec());
    c3_merge(&seqs)
}

/// Fails if objects that a class derives from may stand for integers, which only some of what takes
/// one knows of.
fn check_index(class: &ClassObj) -> R<()> {
    if class.has_special("__index__") { unsupported("special method __index__") } else { Ok(()) }
}

/// Fails for attributes of a class that change it in ways the runtime does not know.
pub fn check_unmodeled(dict: &AttrMap, plain: bool) -> R<()> {
    let found = dict.keys().find(|name| UNMODELED.contains(&&***name) || !plain && OF_OBJECTS.contains(&&***name));
    found.map_or(Ok(()), |name| unsupported(format!("special method {name}")))
}

/// Makes the class of a `class` statement with these bases.
fn define_object(
    interp: &mut Interp,
    def: &Rc<ClassDef>,
    f: &Frame,
    given: Vec<Value>,
    abstract_base: bool,
) -> R<Value> {
    let mut bases = Vec::new();
    let mut exc_base = None;
    let mut layout = Layout::Object;
    for base in given {
        match base {
            Value::Class(c) => {
                super::abcs::check_base(interp, &c)?;
                if exc_base.is_none() {
                    exc_base = c.exc_base;
                }
                if matches!(c.layout, Layout::Tuple(_)) {
                    let library = interp.imports.in_library(interp.line());
                    if def.bases.len() > 1 && !library || c.type_name.contains('.') {
                        return unsupported("these bases with a named tuple");
                    }
                    layout = c.layout.clone();
                }
                if matches!(c.layout, Layout::Node(_)) {
                    return unsupported("a class of nodes with a base of ast");
                }
                bases.push(c);
            }
            Value::Builtin(&"typing.NamedTuple") if def.bases.len() == 1 => layout = super::named::empty(),
            Value::Type(TypeKind::Object)
            | Value::Builtin(&("typing.Generic" | "typing.Protocol" | "typing.TypedDict")) => {}
            Value::ExcType(kind) => {
                if kind.is_subclass(ExcKind::OSError)
                    || matches!(
                        kind,
                        ExcKind::CalledProcessError
                            | ExcKind::TimeoutExpired
                            | ExcKind::JSONDecodeError
                            | ExcKind::TomlDecodeError
                            | ExcKind::UnicodeDecodeError
                            | ExcKind::SyntaxError
                            | ExcKind::IndentationError
                            | ExcKind::TabError
                            | ExcKind::SystemExit
                    )
                {
                    return unsupported(format!("subclassing {}", kind.name()));
                }
                if exc_base.is_some() {
                    return unsupported("multiple builtin exception bases");
                }
                exc_base = Some(kind);
            }
            other => return unsupported(format!("class base of type {}", other.type_name())),
        }
    }
    let Some(mro) = resolution_order(&bases) else {
        return Err(Interp::exc_inexact(
            ExcKind::TypeError,
            "Cannot create a consistent method resolution order (MRO)",
        ));
    };

    let mut dict = class_dict(interp, def, f)?;
    match &layout {
        Layout::Tuple(_) if bases.is_empty() => {}
        Layout::Tuple(_) => super::named::check_specials(&dict)?,
        _ => {
            check_unmodeled(&dict, exc_base.is_none())?;
            // Python makes it a static method by itself.
            if let Some(new @ Value::Func(_)) = dict.get("__new__").cloned() {
                dict.insert(&intern("__new__"), Value::Obj(Rc::new(Obj::StaticMethod(new))));
            }
        }
    }
    let tuple = matches!(layout, Layout::Tuple(_));
    let operators = tuple && (super::named::has_operators(&dict) || bases.iter().any(|base| base.operators));
    let mut class = if tuple && bases.is_empty() {
        super::modules::through_library(super::named::define(interp, def, &dict))?
    } else {
        let qualname = (!def.nested.get()).then(|| def.name.clone());
        ClassObj::new(def.name.clone(), interp.module_name(interp.line()), qualname, mro, dict, layout)
    };
    class.annotations.clone_from(&def.fields);
    if abstract_base {
        super::abc::set_abstracts(&mut class, &bases);
    }
    (class.exc_base, class.operators) = (exc_base, operators);
    if matches!(class.layout, Layout::Object) && exc_base.is_none() {
        super::slots::define(&class)?;
    }
    let class = Rc::new(class);
    if class.lookup("__setattr__").is_some() {
        class.frozen.set(true);
    }
    own_methods(&class);
    if !interp.imports.in_library(interp.line()) {
        check_index(&class)?;
        super::keys::check(&class);
    }
    Ok(Value::Class(class))
}

/// Lets the functions of a new class know it.
pub fn own_methods(class: &Rc<ClassObj>) {
    let weak = Rc::downgrade(class);
    for value in class.dict.borrow().values() {
        set_owner(value, &weak);
    }
}

fn class_dict(interp: &mut Interp, def: &ClassDef, enclosing: &Frame) -> R<AttrMap> {
    // Execute the body in its own frame.
    let closure = Interp::capture(&def.scope, enclosing);
    let mut frame = Interp::new_frame(&def.scope, closure);
    interp.stack.push((super::attrs::label(&def.name), 0));
    let flow = interp.block(&def.body, &mut frame);
    interp.stack.pop();
    match flow? {
        Flow::Normal => {}
        _ => return unsupported("control flow out of a class body"),
    }
    Ok(class_attributes(def, &frame))
}

/// The attributes that the body of a class left in its frame.
pub fn class_attributes(def: &ClassDef, frame: &Frame) -> AttrMap {
    let mut dict = AttrMap::default();
    if let Some(doc) = super::ast::docstring(&def.body) {
        dict.insert(&intern("__doc__"), doc);
    }
    for (name, value) in def.slot_names.borrow().iter().zip(&frame.slots) {
        let value = match value {
            Value::Cell(c) => c.borrow().clone(),
            v => v.clone(),
        };
        if !matches!(value, Value::Undef) {
            dict.insert(name, value);
        }
    }
    dict
}

fn set_owner(value: &Value, owner: &std::rc::Weak<ClassObj>) {
    match value {
        Value::Func(func) => *func.owner.borrow_mut() = Some(owner.clone()),
        Value::Obj(o) => match &**o {
            Obj::StaticMethod(v) | Obj::ClassMethod(v) | Obj::Cached(v, ..) | Obj::CachedProperty(v) => {
                set_owner(v, owner);
            }
            Obj::Context(manager) => {
                if let Some(function) = manager.function() {
                    set_owner(function, owner);
                }
            }
            Obj::Property(get, set) => {
                set_owner(get, owner);
                if let Some(s) = set {
                    set_owner(s, owner);
                }
            }
            _ => {}
        },
        _ => {}
    }
}

// ------------------------------------------------------------------ instantiation

pub fn instantiate(interp: &mut Interp, class: &Rc<ClassObj>, args: Vec<Value>, kw: Kw) -> R<Value> {
    if let Layout::Tuple(fields) = &class.layout {
        return super::named::instantiate(interp, class, fields, args, kw);
    }
    if let Layout::Enum(info) = &class.layout {
        return super::enums::instantiate(interp, class, info, args, kw);
    }
    if let Layout::Node(own) = &class.layout {
        return super::tree::instantiate(class, *own, args, kw);
    }
    let init = class.lookup_cached("__init__", &class.init);
    if let Some(kind) = class.exc_base {
        if init.is_none() && !kw.is_empty() {
            return unsupported("exception keyword arguments");
        }
        let mut obj = ExcObj::new(kind, args.clone(), true);
        obj.class = Some(class.clone());
        let receiver = Value::Exc(Rc::new(obj));
        if let Some(init) = init {
            run_init(interp, init, &receiver, args, kw)?;
        }
        return Ok(receiver);
    }
    if let Some(new) = class.lookup_special("__new__") {
        let new = bind_descriptor(new, None, class)?;
        let given = std::iter::once(Value::Class(class.clone())).chain(args.iter().cloned()).collect();
        let made = interp.call(new, given, kw.clone())?;
        if let Some(init) = init
            && isinstance_class(&made, class)
        {
            run_init(interp, init, &made, args, kw)?;
        }
        return Ok(made);
    }
    super::abc::check_instantiable(class)?;
    let instance = blank_instance(class);
    let receiver = Value::Instance(instance.clone());
    if let Some(init) = init {
        run_init(interp, init, &receiver, args, kw)?;
    } else if let Some(info) = class.dataclass_info().filter(|info| info.generates(DataclassMethod::Init)) {
        dataclass_init(interp, &instance, &info, args, kw)?;
        // The generated `__init__`, which calls it, is Python code: its frame shows in a traceback.
        let done = interp.in_library_call(|interp| call_special(interp, &receiver, "__post_init__", []));
        super::modules::through_library(done)?;
    } else if !args.is_empty() || !kw.is_empty() {
        return Err(Interp::exc(ExcKind::TypeError, format!("{}() takes no arguments", class.name)));
    }
    class.instance_size.set(instance.dict.borrow().len());
    Ok(receiver)
}

/// An instance before its `__init__` runs.
pub fn blank_instance(class: &Rc<ClassObj>) -> Rc<Instance> {
    let dict = RefCell::new(AttrMap::with_capacity(class.instance_size.get()));
    Rc::new(Instance { class: class.clone(), dict })
}

pub fn run_init(interp: &mut Interp, init: Value, receiver: &Value, args: Vec<Value>, kw: Kw) -> R<()> {
    let result = if let Value::Func(func) = init {
        if kw.is_empty()
            && let [arg] = args.as_slice()
        {
            interp.invoke_pair(&func, receiver.clone(), arg.clone())?
        } else {
            interp.invoke(&func, Some(receiver.clone()), args, kw)?
        }
    } else {
        let mut call_args = Vec::with_capacity(args.len().saturating_add(1));
        call_args.push(receiver.clone());
        call_args.extend(args);
        interp.call(init, call_args, kw)?
    };
    init_returned(&result)
}

pub fn init_returned(result: &Value) -> R<()> {
    if matches!(result, Value::None) {
        Ok(())
    } else {
        Err(Interp::exc(ExcKind::TypeError, format!("__init__() should return None, not '{}'", result.type_name())))
    }
}

// ------------------------------------------------------------------ attributes

pub fn bind_descriptor(attr: Value, receiver: Option<(&mut Interp, &Value)>, class: &Rc<ClassObj>) -> R<Value> {
    Ok(match (&attr, receiver) {
        (Value::Func(_), Some((_, receiver))) => attr.bound_to(receiver),
        (Value::Builtin(name), Some((_, receiver)))
            if ["namedtuple.", "collections.abc.", super::ordering::PREFIX]
                .iter()
                .any(|prefix| name.starts_with(prefix)) =>
        {
            attr.bound_to(receiver)
        }
        (Value::Obj(obj), receiver) => match (&**obj, receiver) {
            (Obj::StaticMethod(f), _) => f.clone(),
            (Obj::ClassMethod(f), _) => f.clone().bound_to(&Value::Class(class.clone())),
            (Obj::Property(get, _), Some((interp, receiver))) => {
                return interp.call_one(get.clone(), receiver.clone());
            }
            (Obj::Cached(..), Some((_, receiver))) => attr.bound_to(receiver),
            (Obj::Context(manager), Some((_, receiver))) if manager.function().is_some() => attr.bound_to(receiver),
            (Obj::Field(_), None) => return unsupported("the descriptor of a field"),
            (Obj::EnumField(name), Some((_, Value::Instance(inst)))) => {
                inst.dict.borrow().get(name).cloned().ok_or_else(|| Ex::Unsupported(format!("attribute {name}")))?
            }
            (Obj::EnumField(name), _) => return Err(super::enums::no_attribute(class, name.trim_matches('_'))),
            _ => attr,
        },
        _ => attr,
    })
}

pub fn instance_attr(interp: &mut Interp, receiver: &Value, inst: &Rc<Instance>, name: &str) -> R<Value> {
    let class_attr = inst.class.lookup(name);
    if !is_property(class_attr.as_ref())
        && let Some(value) = inst.dict.borrow().get(name)
    {
        return Ok(value.clone());
    }
    inherited_attr(interp, receiver, inst, name, class_attr)
}

/// What reading an attribute leads to without running code.
pub enum Attr {
    Value(Value),
    /// The function of a property and the object to call it with.
    Getter(Rc<Function>, Value),
}

/// The most common cases of reading an attribute spelled out in the program.
#[inline]
pub fn plain_attr(receiver: &Value, name: &AttrName) -> Option<Attr> {
    let Value::Instance(inst) = receiver else { return super::named::plain_attr(receiver, name) };
    inst.class
        .peek_found(name, |attr| match attr {
            Value::Obj(obj) => match &**obj {
                Obj::Property(Value::Func(getter), _) => Some(Attr::Getter(getter.clone(), receiver.clone())),
                Obj::EnumField(name) => inst.dict.borrow().get(name).cloned().map(Attr::Value),
                _ => None,
            },
            Value::Func(_) => None,
            attr => Some(Attr::Value(inst.dict.borrow().get_named(name).unwrap_or(attr).clone())),
        })
        .unwrap_or_else(|| inst.dict.borrow().get_hinted(name).cloned().map(Attr::Value))
}

/// `instance_attr` for a name spelled out in the program.
pub fn read_attr(interp: &mut Interp, receiver: &Value, inst: &Rc<Instance>, name: &AttrName) -> R<Value> {
    if let Some(value) = inst.peek(name, |value| Some(value.clone())) {
        return Ok(value);
    }
    let class_attr = inst.class.lookup_name(name);
    if !is_property(class_attr.as_ref())
        && let Some(value) = inst.dict.borrow().get_hinted(name)
    {
        return Ok(value.clone());
    }
    inherited_attr(interp, receiver, inst, &name.id, class_attr)
}

/// The function that calling `receiver.name(...)` runs and what it gets as its first argument,
/// where neither takes running code to find out: a plain, static or class method.
pub fn method(receiver: &Value, name: &AttrName) -> Option<(Rc<Function>, Option<Value>)> {
    let class = match receiver {
        Value::Instance(inst) => &inst.class,
        Value::Class(class) if !name.special || &*name.id == "__init__" => class,
        Value::Tuple(items) => items.class()?,
        _ => return None,
    };
    class.peek(name, |attr| match (attr, receiver) {
        (Value::Func(function), Value::Instance(inst)) if !inst.hides(name) => {
            Some((function.clone(), Some(receiver.clone())))
        }
        (Value::Func(function), Value::Tuple(_)) => Some((function.clone(), Some(receiver.clone()))),
        (Value::Func(function), Value::Class(_)) => Some((function.clone(), None)),
        (Value::Obj(_), Value::Instance(inst)) if inst.owns(name) => None,
        (Value::Obj(obj), _) => match &**obj {
            Obj::StaticMethod(Value::Func(function)) => Some((function.clone(), None)),
            Obj::ClassMethod(Value::Func(function)) => Some((function.clone(), Some(Value::Class(class.clone())))),
            _ => None,
        },
        _ => None,
    })
}

/// `method` for `super().name(...)` in a method that `owner` defines.
pub fn super_method(owner: &Rc<ClassObj>, receiver: &Value, name: &AttrName) -> Option<Rc<Function>> {
    let class = user_class(receiver)?;
    let mut chain = std::iter::once(class).chain(&class.mro).skip_while(|base| !Rc::ptr_eq(base, owner)).skip(1);
    match chain.find_map(|base| base.dict.borrow().get_named(name).cloned())? {
        Value::Func(function) => Some(function),
        _ => None,
    }
}

/// A copy of the `__dict__` of an object, for a program that looks at it once.
pub fn snapshot(object: &Value) -> R<Value> {
    let mut copy = super::value::Map::default();
    match object {
        Value::Instance(inst)
            if !matches!(inst.class.layout, Layout::Tuple(_) | Layout::Enum(_)) && inst.class.slots.get().is_none() =>
        {
            let attributes = inst.dict.borrow();
            for (name, value) in attributes.keys().zip(attributes.values()) {
                copy.insert(super::value::Key(Value::Str(name.clone())), value.clone());
            }
        }
        Value::Obj(object) if let Obj::Namespace(fields) = &**object => {
            for (name, value) in fields.borrow().iter() {
                copy.insert(super::value::Key(Value::Str(name.clone())), value.clone());
            }
        }
        _ => return unsupported(format!("__dict__ of {}", object.type_name())),
    }
    Ok(Value::dict(copy))
}

/// `del receiver.name` or `delattr`.
pub fn delete_attr(object: &Value, name: &str) -> R<()> {
    let Value::Instance(inst) = object else { return unsupported(format!("del on {}", object.type_name())) };
    if is_special(name) || inst.class.frozen.get() || is_property(inst.class.lookup(name).as_ref()) {
        return unsupported(format!("deleting {name}"));
    }
    let mut attributes = inst.dict.borrow_mut();
    if attributes.get(name).is_none() {
        return Err(Interp::no_attribute(object, name));
    }
    attributes.remove(name);
    Ok(())
}

/// Properties go ahead of an instance's own attributes.
fn is_property(attr: Option<&Value>) -> bool {
    matches!(attr, Some(Value::Obj(obj)) if matches!(&**obj, Obj::Property(..)))
}

/// `name` and `value` of the members of an enumeration.
fn is_member_attr(attr: Option<&Value>) -> bool {
    matches!(attr, Some(Value::Obj(obj)) if matches!(&**obj, Obj::EnumField(_)))
}

/// An attribute the instance itself does not have, or that its class has a property for.
fn inherited_attr(
    interp: &mut Interp,
    receiver: &Value,
    inst: &Rc<Instance>,
    name: &str,
    class_attr: Option<Value>,
) -> R<Value> {
    if let Some(attr) = class_attr {
        if let Value::Obj(object) = &attr
            && let Obj::CachedProperty(function) = &**object
        {
            if inst.class.slots.get().is_some() {
                return unsupported("cached_property in a class with __slots__");
            }
            let value = interp.in_library_call(|interp| interp.call_one(function.clone(), receiver.clone()));
            let value = super::modules::through_library(value)?;
            inst.dict.borrow_mut().insert(&intern(name), value.clone());
            return Ok(value);
        }
        return bind_descriptor(attr, Some((interp, receiver)), &inst.class);
    }
    match name {
        "__class__" => return Ok(Value::Class(inst.class.clone())),
        "__dict__" => return unsupported("instance __dict__"),
        super::attrs::DICT_SNAPSHOT | super::attrs::VARS_SNAPSHOT => return snapshot(receiver),
        _ => {}
    }
    if let Some(getattr) = inst.class.lookup_special("__getattr__") {
        return interp.call(getattr, vec![receiver.clone(), Value::str(name)], Vec::new());
    }
    if let Some(plain) = super::enums::plain_of(inst) {
        return super::enums::unwrapped(interp.get_attr(&plain, name));
    }
    if name.starts_with("__") && name.ends_with("__") {
        return unsupported(format!("attribute {name}"));
    }
    Err(Interp::no_attribute(receiver, name))
}

pub fn class_attr(class: &Rc<ClassObj>, name: &str) -> R<Value> {
    match name {
        "__name__" => return Ok(Value::Str(class.name.clone())),
        "__qualname__" => {
            return class
                .qualname
                .as_ref()
                .map_or_else(|| unsupported("qualified name of a nested class"), |name| Ok(Value::Str(name.clone())));
        }
        "__module__" => return Ok(Value::str(class.module)),
        "__doc__" if class.dict.borrow().get("__doc__").is_none() => return Ok(Value::None),
        _ => {}
    }
    if let Some(attr) = class.lookup(name) {
        return bind_descriptor(attr, None, class);
    }
    if let Some(value) = super::enums::class_attr(class, name) {
        return Ok(value);
    }
    if class.abstracts.is_some() && super::abc::of_metaclass(name) {
        if name == "register" && class.module != "collections.abc" {
            return Ok(Value::Builtin(&"abc.register").bound_to(&Value::Class(class.clone())));
        }
        return unsupported(format!("ABCMeta.{name}"));
    }
    if name.starts_with("__") && name.ends_with("__") {
        return unsupported(format!("class attribute {name}"));
    }
    if super::slots::is_slot(class, name) {
        return unsupported("the descriptor of a slot");
    }
    if name == "mro" || name.starts_with('_') && matches!(class.layout, Layout::Enum(_)) {
        return unsupported(format!("class attribute {name}"));
    }
    let message = format!("type object '{}' has no attribute '{name}'", class.name);
    Err(Interp::lacking(&Value::Class(class.clone()), name, message))
}

/// Attributes of instances of user exception classes.
pub fn exception_attr(interp: &mut Interp, receiver: &Value, exc: &Rc<ExcObj>, name: &str) -> R<Option<Value>> {
    if let Some(v) = exc.user_attr(name) {
        return Ok(Some(v));
    }
    let Some(class) = &exc.class else { return Ok(None) };
    match class.lookup(name) {
        Some(attr) => Ok(Some(bind_descriptor(attr, Some((interp, receiver)), class)?)),
        None if name == "__class__" => Ok(Some(Value::Class(class.clone()))),
        None => Ok(None),
    }
}

/// `object.__setattr__(instance, name, value)`, with which a frozen dataclass fills its instances.
pub fn set_directly(object: &Instance, name: &Text, value: Value) -> R<()> {
    let class = &object.class;
    if is_special(name)
        || !matches!(class.layout, Layout::Object)
        || matches!(class.lookup(name), Some(Value::Obj(_) | Value::Func(_)))
        || class.slots.get().is_some_and(|slots| !slots.contains(name))
    {
        return unsupported(format!("object.__setattr__() of {name}"));
    }
    object.dict.borrow_mut().insert(&intern(name), value);
    Ok(())
}

pub fn set_instance_attr(
    interp: &mut Interp,
    inst: &Rc<Instance>,
    receiver: &Value,
    name: &Text,
    value: Value,
) -> R<()> {
    if inst.class.frozen.get()
        && let Some(setter) = inst.class.lookup("__setattr__")
    {
        return interp.call(setter, vec![receiver.clone(), Value::Str(name.clone()), value], Vec::new()).map(|_| ());
    }
    let class_attr = inst.class.lookup(name);
    if is_property(class_attr.as_ref()) || is_special(name) || is_member_attr(class_attr.as_ref()) {
        return set_unusual_attr(interp, inst, receiver, name, value, class_attr.as_ref());
    }
    let name = intern(name);
    if !inst.class.takes(&name) {
        return super::slots::refuse(inst, &name);
    }
    if matches!(class_attr, Some(Value::Func(_))) {
        inst.class.hidden_methods.set(true);
    }
    inst.dict.borrow_mut().insert(&name, value);
    Ok(())
}

/// `set_instance_attr` for a name spelled out in the program.
pub fn write_attr(interp: &mut Interp, inst: &Rc<Instance>, receiver: &Value, name: &AttrName, value: Value) -> R<()> {
    if name.special || inst.class.has_name(name) || !inst.class.takes(&name.id) {
        if inst.class.frozen.get() && inst.class.lookup("__setattr__").is_some() {
            return set_instance_attr(interp, inst, receiver, &name.id, value);
        }
        let class_attr = inst.class.lookup_name(name);
        if name.special || is_property(class_attr.as_ref()) || is_member_attr(class_attr.as_ref()) {
            return set_unusual_attr(interp, inst, receiver, &name.id, value, class_attr.as_ref());
        }
        if !inst.class.takes(&name.id) {
            return super::slots::refuse(inst, &name.id);
        }
        if matches!(class_attr, Some(Value::Func(_))) {
            inst.class.hidden_methods.set(true);
        }
    }
    inst.dict.borrow_mut().insert_hinted(name, value);
    Ok(())
}

fn set_unusual_attr(
    interp: &mut Interp,
    inst: &Instance,
    receiver: &Value,
    name: &str,
    value: Value,
    class_attr: Option<&Value>,
) -> R<()> {
    if is_member_attr(class_attr) {
        let error = Interp::exc(ExcKind::AttributeError, format!("<enum 'Enum'> cannot set attribute '{name}'"));
        return super::modules::through_library(Err(error));
    }
    if let Some(Value::Obj(obj)) = class_attr
        && let Obj::Property(_, setter) = &**obj
    {
        return setter.as_ref().map_or_else(
            || {
                Err(Interp::exc_inexact(
                    ExcKind::AttributeError,
                    format!("property '{name}' of '{}' object has no setter", inst.class.name),
                ))
            },
            |s| interp.call(s.clone(), vec![receiver.clone(), value], Vec::new()).map(|_| ()),
        );
    }
    unsupported(format!("assigning {name}"))
}

pub fn set_class_attr(class: &Rc<ClassObj>, name: &Text, value: Value) -> R<()> {
    if is_special(name) {
        return unsupported(format!("assigning class attribute {name}"));
    }
    super::enums::check_assignment(class, name)?;
    set_owner(&value, &Rc::downgrade(class));
    class.set(&intern(name), value);
    Ok(())
}

pub fn set_exception_attr(exc: &Rc<ExcObj>, name: &Text, value: Value) -> R<()> {
    if exc.class.is_none() {
        return unsupported("attributes on builtin exception instances");
    }
    if matches!(&**name, "args" | "__cause__" | "__context__" | "__traceback__") || name.starts_with("__") {
        return unsupported(format!("assigning exception attribute {name}"));
    }
    let mut dict = exc.dict.borrow_mut();
    match dict.iter_mut().find(|(k, _)| k == name) {
        Some(slot) => slot.1 = value,
        None => dict.push((name.clone(), value)),
    }
    Ok(())
}

// ------------------------------------------------------------------ super()

pub fn make_super(_interp: &mut Interp, owner: Option<Rc<ClassObj>>, first: Option<Value>) -> R<Value> {
    let (Some(owner), Some(first)) = (owner, first) else {
        return unsupported("super() outside a method");
    };
    Ok(Value::Obj(Rc::new(Obj::Super(owner, first))))
}

fn receiver_class(v: &Value) -> Option<Rc<ClassObj>> {
    match v {
        Value::Instance(i) => Some(i.class.clone()),
        Value::Class(c) => Some(c.clone()),
        Value::Exc(e) => e.class.clone(),
        Value::Tuple(items) => items.class().cloned(),
        _ => None,
    }
}

pub fn super_attr(interp: &mut Interp, owner: &Rc<ClassObj>, receiver: &Value, name: &str) -> R<Value> {
    let Some(class) = receiver_class(receiver) else {
        return unsupported("super() with this receiver");
    };
    let mut chain = std::iter::once(&class).chain(&class.mro);
    if !chain.any(|candidate| Rc::ptr_eq(candidate, owner)) {
        return unsupported("super() receiver outside the owner hierarchy");
    }
    if let Some(attr) = chain.find_map(|base| base.dict.borrow().get(name).cloned()) {
        let bound = if matches!(receiver, Value::Class(_)) { None } else { Some((interp, receiver)) };
        return bind_descriptor(attr, bound, &class);
    }
    // Falling through to object / the builtin exception base.
    match (name, receiver) {
        ("__init__", Value::Exc(_)) => Ok(Value::Builtin(&"BaseException.__init__").bound_to(receiver)),
        ("__init__", _) => Ok(Value::Builtin(&"object.__init__").bound_to(receiver)),
        ("__setattr__", Value::Instance(_)) => Ok(Value::Builtin(&"object.__setattr__").bound_to(receiver)),
        ("__str__" | "__repr__", Value::Exc(_)) => {
            Ok(Value::Builtin(if name == "__str__" { &"BaseException.__str__" } else { &"BaseException.__repr__" })
                .bound_to(receiver))
        }
        ("__new__", Value::Class(class)) if matches!(class.layout, Layout::Tuple(_)) => {
            Ok(Value::Builtin(&"namedtuple.__new__"))
        }
        ("__new__", Value::Class(class)) if matches!(class.layout, Layout::Object) && class.exc_base.is_none() => {
            Ok(Value::Builtin(&"object.__new__"))
        }
        ("__repr__" | "__str__", Value::Tuple(_)) => Ok(Value::Builtin(&"namedtuple.__repr__").bound_to(receiver)),
        _ => unsupported(format!("super().{name} on a builtin base")),
    }
}

trait BoundTo {
    fn bound_to(self, receiver: &Value) -> Value;
}

impl BoundTo for Value {
    fn bound_to(self, receiver: &Value) -> Value {
        Self::Bound(Rc::new((receiver.clone(), self)))
    }
}

/// Builtin base-class methods reachable through `super()`.
pub fn call_base_method(interp: &mut Interp, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    no_kw(&kw, name)?;
    drop(kw);
    let mut args = args.into_iter();
    let receiver = args.next().unwrap_or(Value::None);
    match (name, &receiver) {
        ("BaseException.__init__", Value::Exc(e)) => {
            *e.args.borrow_mut() = args.collect();
            Ok(Value::None)
        }
        ("BaseException.__str__", Value::Exc(e)) => interp.exception_text(e).map(Value::string),
        ("object.__init__", _) => {
            if args.next().is_some() {
                return Err(Interp::exc(
                    ExcKind::TypeError,
                    "object.__init__() takes exactly one argument (the instance to initialize)",
                ));
            }
            Ok(Value::None)
        }
        ("object.__setattr__", Value::Instance(object))
            if let (Some(Value::Str(name)), Some(value)) = (args.next(), args.next()) =>
        {
            set_directly(object, &name, value).map(|()| Value::None)
        }
        ("object.__new__", Value::Class(class)) if args.next().is_none() => {
            super::abc::check_instantiable(class)?;
            Ok(Value::Instance(blank_instance(class)))
        }
        _ => unsupported(format!("base method {name}")),
    }
}

// ------------------------------------------------------------------ special methods

pub fn user_class(value: &Value) -> Option<&Rc<ClassObj>> {
    match value {
        Value::Instance(inst) => Some(&inst.class),
        Value::Exc(exc) => exc.class.as_ref(),
        Value::Tuple(items) => items.class(),
        _ => None,
    }
}

/// Whether the class of `value` is a proper subclass of that of `other`, so that the methods of
/// `value` go first in an operation on both.
fn refines(value: &Value, other: &Value) -> bool {
    match (user_class(value), user_class(other)) {
        (Some(class), Some(base)) => !Rc::ptr_eq(class, base) && class.is_subclass(base),
        (Some(_), None) => matches!((value, other), (Value::Tuple(_), Value::Tuple(_))),
        _ => false,
    }
}

fn special_method<'a>(receiver: &'a Value, name: &'static str) -> Option<(&'a Rc<ClassObj>, Value)> {
    let class = user_class(receiver)?;
    Some((class, class.lookup_special(name)?))
}

/// Call a special method defined by the receiver's user class. `None` if not defined.
pub fn call_special(
    interp: &mut Interp,
    receiver: &Value,
    name: &'static str,
    args: impl IntoIterator<Item = Value>,
) -> R<Option<Value>> {
    let Some((class, method)) = special_method(receiver, name) else { return Ok(None) };
    if let Value::Func(function) = &method {
        let mut args = args.into_iter();
        return match (args.next(), args.next()) {
            (Some(arg), None) => interp.invoke_pair(function, receiver.clone(), arg).map(Some),
            (first, second) => {
                let args = first.into_iter().chain(second).chain(args);
                interp.invoke(function, Some(receiver.clone()), args, Vec::new()).map(Some)
            }
        };
    }
    let callee = bind_descriptor(method, Some((interp, receiver)), class)?;
    interp.call(callee, args.into_iter().collect(), Vec::new()).map(Some)
}

pub fn has_special(receiver: &Value, name: &'static str) -> bool {
    special_method(receiver, name).is_some()
}

fn special_string(interp: &mut Interp, value: &Value, name: &'static str) -> R<Option<String>> {
    match call_special(interp, value, name, Vec::new())? {
        None => Ok(None),
        Some(Value::Str(text)) => Ok(Some(text.to_string())),
        Some(other) => {
            Err(Interp::exc(ExcKind::TypeError, format!("{name} returned non-string (type {})", other.type_name())))
        }
    }
}

pub fn to_str(interp: &mut Interp, v: &Value) -> R<Option<String>> {
    let text = special_string(interp, v, "__str__")?;
    if text.is_none()
        && let Some(text) = super::enums::text(v)
    {
        return Ok(Some(text));
    }
    if text.is_none() && matches!(v, Value::Instance(_)) {
        return repr(interp, v).map(Some);
    }
    Ok(text)
}

pub fn repr(interp: &mut Interp, v: &Value) -> R<String> {
    if let Some(text) = special_string(interp, v, "__repr__")? {
        return Ok(text);
    }
    if let Value::Instance(inst) = v
        && let Some(info) = inst.class.dataclass_info()
        && info.generates(DataclassMethod::Repr)
    {
        let Some(qualname) = &inst.class.qualname else {
            return unsupported("repr of a dataclass defined in a function");
        };
        let mut out = format!("{qualname}(");
        for (index, field) in info.fields.iter().filter(|field| field.repr).enumerate() {
            repr_separator(index, &mut out);
            // The generated `__repr__` is Python code: its frames show in a traceback.
            let value = super::modules::through_library(instance_attr(interp, v, inst, &field.name))?;
            out.push_str(&field.name);
            out.push('=');
            let shown = interp.in_library_call(|interp| interp.repr(&value));
            out.push_str(&super::modules::through_library(shown)?);
        }
        out.push(')');
        return Ok(out);
    }
    match v {
        Value::Instance(_) if super::enums::is_member(v) => super::enums::repr(interp, v),
        Value::Instance(inst) if matches!(inst.class.layout, Layout::Node(_)) => super::tree::repr(interp, inst),
        Value::Class(class) if let Some(info) = super::enums::of(class) => Ok(super::enums::class_repr(class, info)),
        Value::Instance(_) | Value::Bound(_) if interp.imports.in_library(interp.line()) => Ok(v.repr_string()),
        Value::Instance(_) => unsupported("default repr includes an address"),
        Value::Class(class) if class.qualname.is_none() => unsupported("repr of a nested class"),
        Value::Bound(_) => unsupported("repr of a bound method"),
        _ => Ok(v.repr_string()),
    }
}

/// repr of containers holding user objects.
pub fn repr_container(interp: &mut Interp, v: &Value, out: &mut String, depth: usize) -> R<()> {
    if depth > 200 {
        return unsupported("deep repr");
    }
    let depth = depth.saturating_add(1);
    match v {
        Value::List(list) => {
            let items = list.borrow().clone();
            repr_sequence(interp, &items, out, depth, false)?;
        }
        Value::Tuple(tuple) if let Some((name, fields)) = tuple.labels() => {
            if has_special(v, "__repr__") {
                out.push_str(&repr(interp, v)?);
                return Ok(());
            }
            out.push_str(name);
            out.push('(');
            for (index, (field, item)) in fields.names.iter().zip(tuple.iter()).enumerate() {
                repr_separator(index, out);
                out.push_str(field);
                out.push('=');
                repr_container(interp, item, out, depth)?;
            }
            out.push(')');
        }
        Value::Tuple(tuple) => repr_sequence(interp, tuple, out, depth, true)?,
        Value::Obj(object) => repr_object(interp, v, object, out, depth)?,
        Value::Set(set) if set.borrow().is_empty() => out.push_str("set()"),
        Value::FrozenSet(set) if set.is_empty() => out.push_str("frozenset()"),
        Value::Set(_) | Value::FrozenSet(_) => {
            let items = match v {
                Value::Set(set) => super::value::set_order_checked(&set.borrow()),
                Value::FrozenSet(set) => super::value::set_order_checked(set),
                _ => None,
            };
            let Some(items) = items else { return unsupported("set display order") };
            let frozen = matches!(v, Value::FrozenSet(_));
            out.push_str(if frozen { "frozenset({" } else { "{" });
            repr_items(interp, &items, out, depth)?;
            out.push_str(if frozen { "})" } else { "}" });
        }
        Value::Dict(dict) => {
            let kind = dict.borrow().kind.clone();
            match &kind {
                DictKind::Plain => {}
                DictKind::Counter => out.push_str("Counter("),
                DictKind::Ordered => out.push_str("OrderedDict("),
                DictKind::Default(factory) => {
                    out.push_str("defaultdict(");
                    repr_container(interp, factory, out, depth)?;
                    out.push_str(", ");
                }
            }
            let items: Vec<(Value, Value)> = if matches!(kind, DictKind::Counter) {
                dict.borrow().ranked().into_iter().map(|(key, value)| (key.0.clone(), value.clone())).collect()
            } else {
                dict.borrow().map.iter().map(|(key, value)| (key.0.clone(), value.clone())).collect()
            };
            out.push('{');
            for (index, (key, value)) in items.iter().enumerate() {
                repr_separator(index, out);
                repr_container(interp, key, out, depth)?;
                out.push_str(": ");
                repr_container(interp, value, out, depth)?;
            }
            out.push_str(if matches!(kind, DictKind::Plain) { "}" } else { "})" });
        }
        Value::Instance(_) | Value::Class(_) | Value::Bound(_) => out.push_str(&repr(interp, v)?),
        Value::Exc(e) if e.class.is_some() => out.push_str(&exception_repr(interp, v, e)?),
        other => out.push_str(&interp.repr(other)?),
    }
    Ok(())
}

/// `repr_container` for an object of the library.
fn repr_object(interp: &mut Interp, v: &Value, object: &Obj, out: &mut String, depth: usize) -> R<()> {
    match object {
        Obj::Deque(deque) => {
            let items = Vec::from(deque.borrow().items.clone());
            out.push_str("deque(");
            repr_sequence(interp, &items, out, depth, false)?;
            deque.borrow().repr_end(out);
        }
        Obj::DictView(kind, dict) => {
            let items: Vec<Value> = dict
                .borrow()
                .map
                .iter()
                .map(|(key, value)| match kind {
                    ViewKind::Keys => key.0.clone(),
                    ViewKind::Values => value.clone(),
                    ViewKind::Items => Value::tuple(vec![key.0.clone(), value.clone()]),
                })
                .collect();
            out.push_str(kind.name(&dict.borrow()));
            out.push('(');
            repr_sequence(interp, &items, out, depth, false)?;
            out.push(')');
        }
        Obj::Namespace(fields) => {
            let fields = fields.borrow().clone();
            out.push_str("namespace(");
            for (index, (name, value)) in fields.iter().enumerate() {
                repr_separator(index, out);
                out.push_str(name);
                out.push('=');
                repr_container(interp, value, out, depth)?;
            }
            out.push(')');
        }
        _ => out.push_str(&interp.repr(v)?),
    }
    Ok(())
}

fn repr_sequence(interp: &mut Interp, items: &[Value], out: &mut String, depth: usize, tuple: bool) -> R<()> {
    let (open, close) = if tuple { ('(', ')') } else { ('[', ']') };
    out.push(open);
    repr_items(interp, items, out, depth)?;
    if tuple && items.len() == 1 {
        out.push(',');
    }
    out.push(close);
    Ok(())
}

fn repr_items(interp: &mut Interp, items: &[Value], out: &mut String, depth: usize) -> R<()> {
    for (index, item) in items.iter().enumerate() {
        repr_separator(index, out);
        repr_container(interp, item, out, depth)?;
    }
    Ok(())
}

fn plain_dict_items(dict: &RefCell<Dict>, reason: &str) -> R<Vec<(Value, Value)>> {
    let dict = dict.borrow();
    if !matches!(dict.kind, DictKind::Plain) {
        return unsupported(reason);
    }
    Ok(dict.map.iter().map(|(key, value)| (key.0.clone(), value.clone())).collect())
}

pub fn exception_repr(interp: &mut Interp, v: &Value, e: &Rc<ExcObj>) -> R<String> {
    if has_special(v, "__repr__") {
        return repr(interp, v);
    }
    if e.kind == ExcKind::HttpError
        && let (Some(code), Some(message)) = (e.attr("code"), e.attr("msg"))
    {
        return Ok(format!("<HTTPError {}: {}>", interp.repr(&code)?, interp.repr(&message)?));
    }
    let mut out = format!("{}(", e.short_name());
    let args = e.args.borrow().clone();
    for (index, arg) in args.iter().enumerate() {
        repr_separator(index, &mut out);
        out.push_str(&interp.repr(arg)?);
    }
    e.push_keywords(&mut out);
    out.push(')');
    Ok(out)
}

pub fn contains_user_objects(v: &Value, depth: usize) -> bool {
    if depth > 50 {
        return true;
    }
    let depth = depth.saturating_add(1);
    match v {
        Value::Instance(_) | Value::Class(_) | Value::Bound(_) => true,
        Value::Exc(e) => e.class.is_some() || e.holds_objects(),
        Value::List(l) => l.borrow().iter().any(|x| contains_user_objects(x, depth)),
        Value::Tuple(t) => {
            is_user(v) || has_special(v, "__repr__") || t.iter().any(|x| contains_user_objects(x, depth))
        }
        Value::Dict(d) => {
            let d = d.borrow();
            matches!(&d.kind, DictKind::Default(factory) if contains_user_objects(factory, depth))
                || d.map.iter().any(|(k, x)| contains_user_objects(&k.0, depth) || contains_user_objects(x, depth))
        }
        Value::FrozenSet(s) => s.iter().any(|k| contains_user_objects(&k.0, depth)),
        Value::Set(s) => s.borrow().iter().any(|k| contains_user_objects(&k.0, depth)),
        Value::Obj(object) => object.any_content(|value| contains_user_objects(value, depth)),
        _ => false,
    }
}

const fn binop_names(op: BinOp) -> (&'static str, &'static str, &'static str) {
    match op {
        BinOp::Add => ("__add__", "__radd__", "+"),
        BinOp::Sub => ("__sub__", "__rsub__", "-"),
        BinOp::Mul => ("__mul__", "__rmul__", "*"),
        BinOp::Div => ("__truediv__", "__rtruediv__", "/"),
        BinOp::FloorDiv => ("__floordiv__", "__rfloordiv__", "//"),
        BinOp::Mod => ("__mod__", "__rmod__", "%"),
        BinOp::Pow => ("__pow__", "__rpow__", "** or pow()"),
        BinOp::LShift => ("__lshift__", "__rlshift__", "<<"),
        BinOp::RShift => ("__rshift__", "__rrshift__", ">>"),
        BinOp::BitAnd => ("__and__", "__rand__", "&"),
        BinOp::BitOr => ("__or__", "__ror__", "|"),
        BinOp::BitXor => ("__xor__", "__rxor__", "^"),
        BinOp::MatMul => ("__matmul__", "__rmatmul__", "@"),
    }
}

pub fn is_user(v: &Value) -> bool {
    match v {
        Value::Instance(_) => true,
        Value::Exc(e) => e.class.is_some(),
        Value::Tuple(items) => items.class().is_some_and(|class| class.operators),
        _ => false,
    }
}

pub fn any_user(a: &Value, b: &Value) -> bool {
    is_user(a) || is_user(b)
}

/// `divmod(a, b)` where one of them is an object.
pub fn division(interp: &mut Interp, a: &Value, b: &Value) -> R<Value> {
    if refines(b, a) {
        return unsupported("divmod() with a derived class");
    }
    for (name, receiver, other) in [("__divmod__", a, b), ("__rdivmod__", b, a)] {
        if let Some(result) = call_special(interp, receiver, name, [other.clone()])?
            && !is_not_implemented(&result)
        {
            return Ok(result);
        }
    }
    let (a, b) = (a.type_name(), b.type_name());
    Err(Interp::type_error(format!("unsupported operand type(s) for divmod(): '{a}' and '{b}'")))
}

pub fn binop(interp: &mut Interp, op: BinOp, a: Value, b: Value) -> R<Value> {
    if let Some(result) = super::enums::binop(interp, op, &a, &b)? {
        return Ok(result);
    }
    let (forward, reflected, symbol) = binop_names(op);
    let mut attempts = [(forward, &a, &b), (reflected, &b, &a)];
    if refines(&b, &a)
        && let Some((_, method)) = special_method(&b, reflected)
        && special_method(&a, reflected).is_none_or(|(_, other)| !method.is(&other))
    {
        attempts.reverse();
    }
    for (name, receiver, other) in attempts {
        if (name == forward || !same_class(&a, &b))
            && let Some(result) = call_special(interp, receiver, name, [other.clone()])?
            && !is_not_implemented(&result)
        {
            return Ok(result);
        }
    }
    if !is_user(&a) && !is_user(&b) {
        return interp.binop(op, a, b);
    }
    let object = |value: &Value| matches!(value, Value::Instance(_) | Value::Exc(_));
    let own = |value: &Value, name| matches!(value, Value::Tuple(_)) && has_special(value, name);
    // A class that has these does not join or repeat as a sequence.
    let joins = op != BinOp::Add || !own(&a, "__add__");
    if op == BinOp::Mul && [&a, &b].into_iter().any(|value| own(value, "__mul__") || own(value, "__rmul__")) {
        return unsupported("repeating a named tuple with a product of its own");
    }
    if joins && !object(&a) && !object(&b) {
        let plain = |value: Value| match value {
            Value::Tuple(items) if items.class().is_some() => Value::tuple(items.to_vec()),
            value => value,
        };
        let result = interp.binop(op, plain(a.clone()), plain(b.clone()));
        if result.is_ok() || op == BinOp::Mod && matches!(a, Value::Str(_)) {
            return result;
        }
    } else if super::objects::is_set_view(&b) && matches!(op, BinOp::Sub | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor)
    {
        return super::objects::view_binop(interp, op, &a, &b);
    }
    if joins && let Some(error) = super::interp::sequence_error(op, &a, &b) {
        return Err(error);
    }
    Err(Interp::exact(
        ExcKind::TypeError,
        format!("unsupported operand type(s) for {symbol}: '{}' and '{}'", a.type_name(), b.type_name()),
    ))
}

fn same_class(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Instance(x), Value::Instance(y)) => Rc::ptr_eq(&x.class, &y.class),
        _ => false,
    }
}

const fn comparison(op: CmpOp) -> (CmpOp, &'static str, &'static str) {
    match op {
        CmpOp::Eq => (CmpOp::Eq, "__eq__", "=="),
        CmpOp::Ne => (CmpOp::Ne, "__ne__", "!="),
        CmpOp::Lt => (CmpOp::Gt, "__lt__", "<"),
        CmpOp::Le => (CmpOp::Ge, "__le__", "<="),
        CmpOp::Gt => (CmpOp::Lt, "__gt__", ">"),
        CmpOp::Ge => (CmpOp::Le, "__ge__", ">="),
        other => (other, "__ge__", ">="),
    }
}

/// The fields of an object of a dataclass that say what it is equal to.
pub fn compared_fields(interp: &mut Interp, value: &Value, object: &Rc<Instance>) -> R<Vec<Value>> {
    let Some(info) = object.class.dataclass_info() else { return Ok(Vec::new()) };
    info.compared.iter().map(|name| read_attr(interp, value, object, name)).collect()
}

/// One direction of a rich comparison, including generated dataclass methods.
fn try_compare(interp: &mut Interp, op: CmpOp, a: &Value, b: &Value) -> R<Option<Value>> {
    let (_, name, _) = comparison(op);
    if let Some(result) = call_special(interp, a, name, [b.clone()])? {
        return Ok(Some(result));
    }
    if op == CmpOp::Ne
        && let Some(eq) = call_special(interp, a, "__eq__", [b.clone()])?
    {
        if is_not_implemented(&eq) {
            return Ok(Some(eq));
        }
        return Ok(Some(Value::Bool(!interp.truthy(&eq)?)));
    }
    if let Value::Instance(x) = a
        && let Some(info) = x.class.dataclass_info()
    {
        let applies = match op {
            CmpOp::Eq | CmpOp::Ne => info.generates(DataclassMethod::Eq),
            _ => info.generates(DataclassMethod::Order),
        };
        if applies {
            let Value::Instance(y) = b else { return Ok(Some(not_implemented())) };
            if !Rc::ptr_eq(&x.class, &y.class) {
                return Ok(Some(not_implemented()));
            }
            // The generated comparison is Python code: its frame shows in a traceback.
            let left = Value::tuple(compared_fields(interp, a, x)?);
            let right = Value::tuple(compared_fields(interp, b, y)?);
            let result = interp.in_library_call(|interp| rich_compare(interp, op, &left, &right));
            let result = super::modules::through_library(result)?;
            return Ok(Some(Value::Bool(result)));
        }
    }
    Ok(None)
}

impl Interp {
    /// Whether an item of a container is what is looked for.
    pub(super) fn same(&mut self, item: &Value, wanted: &Value) -> R<bool> {
        Ok(item.is(wanted) || rich_compare(self, CmpOp::Eq, item, wanted)?)
    }
}

/// Rich comparison where at least one side is a user object.
pub fn rich_compare(interp: &mut Interp, op: CmpOp, a: &Value, b: &Value) -> R<bool> {
    let result = rich_compare_value(interp, op, a, b)?;
    interp.truthy(&result)
}

/// `a op b` with user classes involved, as the special method returned it.
pub fn rich_compare_value(interp: &mut Interp, op: CmpOp, a: &Value, b: &Value) -> R<Value> {
    if let Some((a, b)) = super::enums::plain_pair(a, b) {
        return super::enums::unwrapped(rich_compare_value(interp, op, &a, &b));
    }
    if !contains_user_objects(a, 0) && !contains_user_objects(b, 0) {
        return interp.compare(op, a, b).map(Value::Bool);
    }
    if let (Value::Tuple(_) | Value::List(_), Value::Tuple(_) | Value::List(_)) = (a, b) {
        return sequence_compare(interp, op, a, b).map(Value::Bool);
    }
    if !is_user(a) && !is_user(b) && !matches!((a, b), (Value::Class(_), _) | (_, Value::Class(_))) {
        return container_compare(interp, op, a, b).map(Value::Bool);
    }
    let mut attempts = [(op, a, b), (comparison(op).0, b, a)];
    if refines(b, a) {
        attempts.reverse();
    }
    for (op, left, right) in attempts {
        if let Some(result) = try_compare(interp, op, left, right)?
            && !is_not_implemented(&result)
        {
            return Ok(result);
        }
    }
    comparison_fallback(op, a, b, a.is(b)).map(Value::Bool)
}

/// Compares containers other than lists and tuples, one of which holds user objects.
fn container_compare(interp: &mut Interp, op: CmpOp, a: &Value, b: &Value) -> R<bool> {
    if !matches!(op, CmpOp::Eq | CmpOp::Ne) {
        return interp.compare(op, a, b);
    }
    let equal = py_eq(a, b);
    if !super::interp::take_user_eq() {
        return Ok(equal == (op == CmpOp::Eq));
    }
    let (Value::Dict(x), Value::Dict(y)) = (a, b) else {
        return unsupported("comparing library objects that hold user objects");
    };
    let reason = "comparing dict subclasses that hold user objects";
    let (x, y_len) = (plain_dict_items(x, reason)?, plain_dict_items(y, reason)?.len());
    let mut equal = x.len() == y_len;
    for (key, value) in x {
        if !equal {
            break;
        }
        let other = y.borrow().map.get(&KeyRef(&key)).cloned();
        equal = match other {
            Some(other) => value.is(&other) || rich_compare(interp, CmpOp::Eq, &value, &other)?,
            None => false,
        };
    }
    Ok(equal == (op == CmpOp::Eq))
}

fn comparison_fallback(op: CmpOp, a: &Value, b: &Value, equal: bool) -> R<bool> {
    match op {
        CmpOp::Eq => Ok(equal),
        CmpOp::Ne => Ok(!equal),
        _ => Err(Interp::exact(
            ExcKind::TypeError,
            format!(
                "'{}' not supported between instances of '{}' and '{}'",
                comparison(op).2,
                a.type_name(),
                b.type_name()
            ),
        )),
    }
}

fn sequence_compare(interp: &mut Interp, op: CmpOp, a: &Value, b: &Value) -> R<bool> {
    let (left, right) = match (a, b) {
        (Value::Tuple(x), Value::Tuple(y)) => (x.to_vec(), y.to_vec()),
        (Value::List(x), Value::List(y))
            if matches!(op, CmpOp::Eq | CmpOp::Ne) && x.borrow().len() != y.borrow().len() =>
        {
            return comparison_fallback(op, a, b, false);
        }
        (Value::List(x), Value::List(y)) => (x.borrow().clone(), y.borrow().clone()),
        _ => return comparison_fallback(op, a, b, false),
    };
    for (x, y) in left.iter().zip(&right) {
        if !x.is(y) && !rich_compare(interp, CmpOp::Eq, x, y)? {
            return match op {
                CmpOp::Eq => Ok(false),
                CmpOp::Ne => Ok(true),
                _ => rich_compare(interp, op, x, y),
            };
        }
    }
    let (left, right) = (left.len(), right.len());
    Ok(match op {
        CmpOp::Eq => left == right,
        CmpOp::Ne => left != right,
        CmpOp::Lt => left < right,
        CmpOp::Le => left <= right,
        CmpOp::Gt => left > right,
        _ => left >= right,
    })
}

// ------------------------------------------------------------------ decorators & dataclasses

pub fn dataclass(args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let generated = [
        (DataclassMethod::Init, "init", true),
        (DataclassMethod::Repr, "repr", true),
        (DataclassMethod::Eq, "eq", true),
        (DataclassMethod::Order, "order", false),
        (DataclassMethod::Frozen, "frozen", false),
    ];
    let generated = generated
        .into_iter()
        .fold(Generated::default(), |all, (method, name, default)| all.with(method, flag(&mut kw, name, default)));
    let slots = flag(&mut kw, "slots", false);
    for name in ["unsafe_hash", "kw_only", "match_args", "weakref_slot"] {
        if let Some(v) = take_kw(&mut kw, name) {
            let default_true = name == "match_args";
            if v.truthy() != default_true {
                return unsupported(format!("dataclass({name}=...)"));
            }
        }
    }
    no_kw(&kw, "dataclass")?;
    match args.into_iter().next() {
        None => Ok(Value::Obj(Rc::new(Obj::DataclassDecorator(generated, slots)))),
        Some(Value::Class(c)) => apply_dataclass(c, generated, slots),
        Some(_) => unsupported("dataclass on a non-class"),
    }
}

/// Adds to a dataclass what `wanted` says, and `__slots__` for its fields if it is to have those.
pub fn apply_dataclass(class: Rc<ClassObj>, wanted: Generated, slots: bool) -> R<Value> {
    let (order, frozen) = (wanted.has(DataclassMethod::Order), wanted.has(DataclassMethod::Frozen));
    if !matches!(class.layout, Layout::Object) {
        return unsupported("a dataclass that is not a plain class");
    }
    if order && !wanted.has(DataclassMethod::Eq) {
        return Err(Interp::exc(ExcKind::ValueError, "eq must be true if order is true"));
    }
    let mut fields = indexmap::IndexMap::new();
    for base in class.mro.iter().rev() {
        if let Some(info) = base.dataclass_info() {
            if info.generates(DataclassMethod::Frozen) != frozen {
                return unsupported("a dataclass that is frozen but not its base, or the other way round");
            }
            fields.extend(info.fields.iter().map(|field| (field.name.clone(), field.clone())));
        }
    }
    for (name, special) in &class.annotations {
        if *special {
            return unsupported("ClassVar/InitVar dataclass fields");
        }
        fields.insert(name.clone(), annotated_field(&class, name)?);
    }
    let fields: Vec<_> = fields.into_values().collect();
    let mut seen_default = false;
    for field in fields.iter().filter(|field| field.init) {
        let has_default = field.default.is_some() || field.factory.is_some();
        if seen_default && !has_default {
            return Err(Interp::exc_inexact(
                ExcKind::TypeError,
                format!("non-default argument '{}' follows default argument", field.name),
            ));
        }
        seen_default |= has_default;
    }
    if fields.iter().any(|field| matches!(class.lookup(&field.name), Some(Value::Func(_)))) {
        class.hidden_methods.set(true);
    }
    let own = |name: &str| class.dict.borrow().contains_key(name);
    let methods =
        [(DataclassMethod::Init, "__init__"), (DataclassMethod::Repr, "__repr__"), (DataclassMethod::Eq, "__eq__")];
    let mut generated = wanted;
    for (method, name) in methods {
        generated = generated.with(method, wanted.has(method) && !own(name));
    }
    let mut names = methods.map(|(method, name)| (generated.has(method), name)).to_vec();
    names.extend(["__lt__", "__le__", "__gt__", "__ge__"].map(|name| (order, name)));
    if names.into_iter().any(|(generates, name)| generates && class.lookup(name).is_some()) {
        return unsupported("a dataclass method over an inherited one");
    }
    if frozen && !generated.has(DataclassMethod::Eq) {
        return unsupported("a frozen dataclass with an equality of its own");
    }
    generated = generated.with(DataclassMethod::Hash, frozen && !own("__hash__"));
    class.frozen.set(frozen || class.frozen.get());
    if !own("__match_args__") {
        let names = fields.iter().filter(|field| field.init).map(|field| Value::Str(field.name.clone())).collect();
        class.set(&intern("__match_args__"), Value::tuple(names));
    }
    if slots {
        if own("__slots__") || class.mro.iter().any(|base| base.slots.get().is_none()) {
            return unsupported("dataclass(slots=True) with __slots__ or with a base without");
        }
        for field in &fields {
            class.remove(&field.name);
        }
        super::slots::restrict(&class, fields.iter().map(|field| intern(&field.name)).collect());
    }
    let info = DataclassInfo::new(fields, generated);
    *class.dataclass.borrow_mut() = Some(Rc::new(info));
    Ok(Value::Class(class))
}

fn annotated_field(class: &ClassObj, name: &Text) -> R<DataclassField> {
    let value = class.dict.borrow().get(name).cloned();
    if let Some(Value::Obj(obj)) = &value
        && let Obj::FieldSpec(spec) = &**obj
    {
        if let Some(default) = &spec.default {
            class.set(name, default.clone());
        } else {
            class.remove(name);
        }
        return Ok(DataclassField { name: name.clone(), ..spec.clone() });
    }
    if let Some(value @ (Value::List(_) | Value::Dict(_) | Value::Set(_))) = &value {
        return Err(Interp::exc_inexact(
            ExcKind::ValueError,
            format!("mutable default {} for field {name} is not allowed: use default_factory", value.type_name()),
        ));
    }
    Ok(DataclassField { name: name.clone(), default: value, factory: None, init: true, repr: true, compare: true })
}

fn dataclass_init(interp: &mut Interp, inst: &Instance, info: &DataclassInfo, args: Vec<Value>, kw: Kw) -> R<()> {
    let given =
        |(index, field): (usize, &DataclassField)| field.init && (index < args.len() || field.default.is_some());
    let blank = inst.dict.borrow().len() == 0;
    if blank && kw.is_empty() && args.len() <= info.fields.len() && info.fields.iter().enumerate().all(given) {
        let mut args = args.into_iter();
        let mut dict = inst.dict.borrow_mut();
        for field in &info.fields {
            if let Some(value) = args.next().or_else(|| field.default.clone()) {
                dict.append(&field.name, value);
            }
        }
        return Ok(());
    }
    let class = &inst.class;
    let params: Vec<_> = info.fields.iter().filter(|field| field.init).collect();
    if args.len() > params.len() {
        return Err(Interp::exc_inexact(
            ExcKind::TypeError,
            format!(
                "{}.__init__() takes {} positional arguments but {} were given",
                class.name,
                params.len().saturating_add(1),
                args.len().saturating_add(1)
            ),
        ));
    }
    let mut values: Vec<_> = args.into_iter().map(Some).collect();
    values.resize_with(params.len(), || None);
    for (name, value) in kw {
        let Some(slot) = params.iter().zip(&mut values).find_map(|(param, slot)| (param.name == name).then_some(slot))
        else {
            return Err(Interp::exc_inexact(
                ExcKind::TypeError,
                format!("{}.__init__() got an unexpected keyword argument '{name}'", class.name),
            ));
        };
        if slot.is_some() {
            return Err(Interp::exc_inexact(
                ExcKind::TypeError,
                format!("{}.__init__() got multiple values for argument '{name}'", class.name),
            ));
        }
        *slot = Some(value);
    }
    let missing: Vec<_> = params
        .iter()
        .zip(&values)
        .filter(|(param, value)| value.is_none() && param.default.is_none() && param.factory.is_none())
        .map(|(param, _)| format!("'{}'", param.name))
        .collect();
    if let Some(message) = missing_arguments(&missing) {
        return Err(Interp::exc(ExcKind::TypeError, format!("{}.__init__() {message}", class.name)));
    }
    let optional = info.fields.iter().filter(|field| !field.init).map(|field| (field, None));
    for (field, arg) in params.into_iter().zip(values).chain(optional) {
        let value = match (arg, &field.default, &field.factory) {
            (Some(value), _, _) => value,
            (None, Some(default), _) => default.clone(),
            // The generated `__init__` is Python code: its frame shows in a traceback.
            (None, None, Some(factory)) => {
                let made = interp.in_library_call(|interp| interp.call(factory.clone(), Vec::new(), Vec::new()));
                super::modules::through_library(made)?
            }
            _ => continue,
        };
        inst.dict.borrow_mut().insert(&field.name, value);
    }
    Ok(())
}

/// The end of the message about arguments a call lacks.
pub fn missing_arguments(missing: &[String]) -> Option<String> {
    let (last, rest) = missing.split_last()?;
    Some(match rest {
        [] => format!("missing 1 required positional argument: {last}"),
        [first] => format!("missing 2 required positional arguments: {first} and {last}"),
        _ => format!("missing {} required positional arguments: {}, and {last}", missing.len(), rest.join(", ")),
    })
}

fn flag(kw: &mut Kw, name: &str, default: bool) -> bool {
    take_kw(kw, name).map_or(default, |value| value.truthy())
}

pub fn field(args: Vec<Value>, mut kw: Kw) -> R<Value> {
    if args.into_iter().next().is_some() {
        return Err(Interp::exc_inexact(ExcKind::TypeError, "field() takes 0 positional arguments"));
    }
    let default = take_kw(&mut kw, "default");
    let factory = take_kw(&mut kw, "default_factory");
    if default.is_some() && factory.is_some() {
        return Err(Interp::exc(ExcKind::ValueError, "cannot specify both default and default_factory"));
    }
    let init = flag(&mut kw, "init", true);
    let repr = flag(&mut kw, "repr", true);
    let compare = flag(&mut kw, "compare", true);
    if take_kw(&mut kw, "hash").is_some_and(|value| !matches!(value, Value::None)) {
        return unsupported("a dataclass field with a say in the hash");
    }
    for ignored in ["metadata", "doc"] {
        take_kw(&mut kw, ignored);
    }
    if take_kw(&mut kw, "kw_only").is_some_and(|v| v.truthy()) {
        return unsupported("kw_only dataclass fields");
    }
    no_kw(&kw, "field")?;
    Ok(Value::Obj(Rc::new(Obj::FieldSpec(DataclassField {
        name: Text::from(""),
        default,
        factory,
        init,
        repr,
        compare,
    }))))
}

/// `dataclasses.replace`: a new object of the same class, whose other fields are those of the first.
pub fn replace(interp: &mut Interp, args: &[Value], mut changes: Kw) -> R<Value> {
    let [value @ Value::Instance(inst)] = args else { return unsupported("replace() of another object") };
    let Some(info) = inst.class.dataclass_info() else {
        return unsupported("replace() of an object that is not from a dataclass");
    };
    for field in &info.fields {
        let given = changes.iter().any(|(name, _)| *name == field.name);
        if !field.init && given {
            return unsupported("replace() of a field that __init__ does not take");
        }
        if field.init && !given {
            changes.push((field.name.clone(), instance_attr(interp, value, inst, &field.name)?));
        }
    }
    interp.call(Value::Class(inst.class.clone()), Vec::new(), changes)
}

pub fn asdict(interp: &mut Interp, v: &Value, tuple: bool) -> R<Value> {
    match v {
        Value::Instance(_) if super::enums::is_member(v) => Ok(v.clone()),
        Value::Instance(inst) => {
            let Some(info) = inst.class.dataclass_info() else {
                return unsupported("deep-copying a user object in asdict");
            };
            let mut map = Map::default();
            let mut items = Vec::new();
            for f in &info.fields {
                let value = instance_attr(interp, v, inst, &f.name)?;
                let converted = asdict(interp, &value, tuple)?;
                if tuple {
                    items.push(converted);
                } else {
                    map.insert(Key(Value::Str(f.name.clone())), converted);
                }
            }
            Ok(if tuple { Value::tuple(items) } else { Value::dict(map) })
        }
        Value::List(list) => {
            let items = list.borrow().clone();
            items.iter().map(|item| asdict(interp, item, tuple)).collect::<R<_>>().map(Value::list)
        }
        Value::Tuple(items) => {
            let converted = items.iter().map(|item| asdict(interp, item, tuple)).collect::<R<_>>()?;
            match items.labels() {
                Some((_, fields)) => fields.copied(items, converted),
                None => Ok(Value::tuple(converted)),
            }
        }
        Value::Dict(dict) => {
            let items = plain_dict_items(dict, "asdict of a dict subclass")?;
            let mut map = Map::default();
            for (k, val) in items {
                let k = asdict(interp, &k, tuple)?;
                let val = asdict(interp, &val, tuple)?;
                map.insert(interp.key(k)?, val);
            }
            Ok(Value::dict(map))
        }
        other => Ok(other.clone()),
    }
}

/// What a function wrapped by `functools.lru_cache` has returned.
#[derive(Debug, Default)]
pub struct Memo {
    results: indexmap::IndexMap<Key, (Value, u64), Hasher64>,
    /// Every use of a bounded cache in order, including uses since superseded by later ones of
    /// the same arguments: the number in `results` tells which is current.
    uses: VecDeque<(u64, Key)>,
    clock: u64,
    hits: usize,
    misses: usize,
}

impl Memo {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// What `cache_info` returns, given how many results there may be.
    pub fn info(&self, limit: Option<usize>) -> R<Value> {
        let limit = limit.map_or(Ok(Value::None), super::builtins::py_int)?;
        let [hits, misses, size] = [self.hits, self.misses, self.results.len()].map(super::builtins::py_int);
        Ok(super::named::cache_info([hits?, misses?, limit, size?]))
    }

    fn get(&mut self, key: &Key, bounded: bool) -> Option<Value> {
        let Some((value, used)) = self.results.get_mut(key) else {
            self.misses = self.misses.saturating_add(1);
            return None;
        };
        self.hits = self.hits.saturating_add(1);
        let value = value.clone();
        if bounded {
            self.clock = self.clock.wrapping_add(1);
            *used = self.clock;
            self.uses.push_back((self.clock, key.clone()));
            if self.uses.len() > self.results.len().saturating_mul(2).saturating_add(64) {
                let results = &self.results;
                self.uses.retain(|(at, key)| results.get(key).is_some_and(|(_, used)| used == at));
            }
        }
        Some(value)
    }

    fn insert(&mut self, key: Key, value: Value, limit: Option<usize>) {
        let Some(limit) = limit else {
            self.results.insert(key, (value, 0));
            return;
        };
        // The function called itself with the same arguments. CPython keeps the first result.
        if self.results.contains_key(&key) {
            return;
        }
        self.clock = self.clock.wrapping_add(1);
        self.uses.push_back((self.clock, key.clone()));
        self.results.insert(key, (value, self.clock));
        while self.results.len() > limit
            && let Some((at, oldest)) = self.uses.pop_front()
        {
            if self.results.get(&oldest).is_some_and(|(_, used)| *used == at) {
                self.results.swap_remove(&oldest);
            }
        }
    }
}

/// The key `CPython` files a call under: a lone string or integer itself, else the tuple of
/// arguments. So `f(1)` and `f(1.0)` are separate calls, though `f(1.0)` and `f(True)` are one.
fn memo_key(interp: &mut Interp, args: &[Value]) -> R<Key> {
    let key = match args {
        [only @ (Value::Str(_) | Value::Int(_) | Value::BigInt(_))] => only.clone(),
        _ => Value::tuple(args.to_vec()),
    };
    interp.identify(&key)?;
    Key::new(key).map_err(|_| Interp::exc_inexact(ExcKind::TypeError, "unhashable argument to a cached function"))
}

pub fn cached_call(
    interp: &mut Interp,
    func: &Value,
    memo: &RefCell<Memo>,
    limit: Option<usize>,
    args: Vec<Value>,
    kw: Kw,
) -> R<Value> {
    if kw.into_iter().next().is_some() {
        return unsupported("keyword arguments to a cached function");
    }
    let key = memo_key(interp, &args)?;
    if let Some(value) = memo.borrow_mut().get(&key, limit.is_some()) {
        return Ok(value);
    }
    let value = interp.call(func.clone(), args, Vec::new())?;
    if limit != Some(0) {
        memo.borrow_mut().insert(key, value.clone(), limit);
    }
    Ok(value)
}

pub fn isinstance_class(v: &Value, class: &Rc<ClassObj>) -> bool {
    match v {
        Value::Instance(i) => i.class.is_subclass(class),
        Value::Exc(e) => e.class.as_ref().is_some_and(|c| c.is_subclass(class)),
        Value::Tuple(items) => items.class().is_some_and(|c| c.is_subclass(class)),
        _ => false,
    }
}

pub fn exception_class_matches(exc: &ExcObj, class: &Rc<ClassObj>) -> bool {
    exc.class.as_ref().is_some_and(|c| c.is_subclass(class))
}
