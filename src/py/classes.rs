//! User-defined classes: definition, instantiation, attribute lookup, special methods,
//! exceptions subclasses, `super()`, and dataclasses.

use super::ast::{BinOp, ClassDef, CmpOp};
use super::builtins::{Kw, no_kw, take_kw};
use super::interp::{Ex, Flow, Frame, Interp, R, unsupported};
use super::objects::Obj;
use super::value::{
    AttrMap, ClassObj, DataclassField, DataclassInfo, DictKind, ExcKind, ExcObj, Instance, Key, Map, TypeKind, Value,
    intern_type_name, is_hashable,
};
use std::cell::RefCell;
use std::rc::Rc;

/// Special methods whose semantics the runtime does not model.
const UNMODELED: &[&str] = &[
    "__new__",
    "__slots__",
    "__getattribute__",
    "__setattr__",
    "__delattr__",
    "__init_subclass__",
    "__set_name__",
    "__get__",
    "__set__",
    "__delete__",
    "__class_getitem__",
    "__format__",
    "__del__",
    "__iadd__",
    "__isub__",
    "__imul__",
    "__itruediv__",
    "__ifloordiv__",
    "__imod__",
    "__ipow__",
    "__iand__",
    "__ior__",
    "__ixor__",
    "__ilshift__",
    "__irshift__",
    "__index__",
    "__int__",
    "__float__",
    "__hash__",
    "__missing__",
    "__reversed__",
    "__round__",
    "__aenter__",
    "__aexit__",
    "__await__",
    "__aiter__",
    "__anext__",
    "__instancecheck__",
    "__subclasscheck__",
    "__dir__",
    "__copy__",
    "__deepcopy__",
    "__reduce__",
    "__getstate__",
    "__setstate__",
    "__post_init__",
    "__match_args__",
    "__abs__",
    "__neg__",
    "__pos__",
    "__invert__",
    "__delitem__",
    "__length_hint__",
];

pub fn not_implemented() -> Value {
    Value::Builtin("NotImplemented")
}

fn is_not_implemented(v: &Value) -> bool {
    matches!(v, Value::Builtin("NotImplemented"))
}

// ------------------------------------------------------------------ definition

fn c3_merge(mut seqs: Vec<Vec<Rc<ClassObj>>>) -> Option<Vec<Rc<ClassObj>>> {
    let mut out = Vec::new();
    loop {
        seqs.retain(|s| !s.is_empty());
        if seqs.is_empty() {
            return Some(out);
        }
        let candidate = seqs.iter().find_map(|s| {
            let head = &s[0];
            let in_tail = seqs.iter().any(|t| t[1..].iter().any(|c| Rc::ptr_eq(c, head)));
            (!in_tail).then(|| head.clone())
        })?;
        for s in &mut seqs {
            if Rc::ptr_eq(&s[0], &candidate) {
                s.remove(0);
            }
        }
        out.push(candidate);
    }
}

pub fn define_class(interp: &mut Interp, def: &Rc<ClassDef>, f: &mut Frame) -> R<Value> {
    let mut decorators = Vec::with_capacity(def.decorators.len());
    for d in &def.decorators {
        decorators.push(interp.eval(d, f)?);
    }
    let mut bases = Vec::new();
    let mut exc_base = None;
    for b in &def.bases {
        match interp.eval(b, f)? {
            Value::Class(c) => {
                if exc_base.is_none() {
                    exc_base = c.exc_base;
                }
                bases.push(c);
            }
            Value::Type(TypeKind::Object) => {}
            Value::ExcType(kind) => {
                if kind.is_subclass(ExcKind::OSError)
                    || matches!(
                        kind,
                        ExcKind::CalledProcessError
                            | ExcKind::TimeoutExpired
                            | ExcKind::JSONDecodeError
                            | ExcKind::UnicodeDecodeError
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
    if !def.keywords.is_empty() {
        return unsupported("class keyword arguments (metaclasses)");
    }
    let mut seqs: Vec<Vec<Rc<ClassObj>>> = bases
        .iter()
        .map(|b| {
            let mut s = vec![b.clone()];
            s.extend(b.mro.iter().cloned());
            s
        })
        .collect();
    seqs.push(bases.clone());
    let Some(mro) = c3_merge(seqs) else {
        return Err(interp.exc_inexact(ExcKind::TypeError, "Cannot create a consistent method resolution order (MRO)"));
    };

    // Execute the body in its own frame.
    let closure = interp.capture(&def.scope, f);
    let mut frame = interp.new_frame(&def.scope, closure);
    interp.stack.push((def.name.clone(), 0));
    let flow = interp.block(&def.body, &mut frame);
    interp.stack.pop();
    match flow? {
        Flow::Normal => {}
        _ => return unsupported("control flow out of a class body"),
    }
    let mut dict = AttrMap::default();
    for (slot, name) in def.slot_names.borrow().iter().enumerate() {
        let value = match &frame.slots[slot] {
            Value::Cell(c) => c.borrow().clone(),
            v => v.clone(),
        };
        if !matches!(value, Value::Undef) {
            dict.insert(name.clone(), value);
        }
    }
    for name in dict.keys() {
        if UNMODELED.contains(&&**name) {
            return unsupported(format!("special method {name}"));
        }
    }
    if dict.contains_key("__eq__") && !dict.contains_key("__hash__") {
        // Defining __eq__ sets __hash__ to None, which the hashability check reads from __eq__.
    }
    let class = Rc::new(ClassObj {
        name: def.name.clone(),
        type_name: intern_type_name(&def.name),
        qualname: (!def.nested.get()).then(|| def.name.clone()),
        bases,
        mro,
        dict: RefCell::new(dict),
        exc_base,
        dataclass: RefCell::new(None),
    });
    record_fields(&class, &def.fields);
    let weak = Rc::downgrade(&class);
    for value in class.dict.borrow().values() {
        set_owner(value, &weak);
    }
    let mut value = Value::Class(class);
    for d in decorators.into_iter().rev() {
        value = interp.call(d, vec![value], Vec::new())?;
    }
    Ok(value)
}

fn set_owner(value: &Value, owner: &std::rc::Weak<ClassObj>) {
    match value {
        Value::Func(func) => *func.owner.borrow_mut() = Some(owner.clone()),
        Value::Obj(o) => match &**o {
            Obj::StaticMethod(v) | Obj::ClassMethod(v) | Obj::Cached(v, ..) => set_owner(v, owner),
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
    if let Some(kind) = class.exc_base {
        let init = user_function(class, "__init__");
        if init.is_none() && !kw.is_empty() {
            return unsupported("exception keyword arguments");
        }
        let mut obj = ExcObj::new(kind, args.clone(), true);
        obj.class = Some(class.clone());
        let exc = Rc::new(obj);
        if let Some(init) = init {
            let mut call_args = vec![Value::Exc(exc.clone())];
            call_args.extend(args);
            let result = interp.call(init, call_args, kw)?;
            if !matches!(result, Value::None) {
                return Err(interp
                    .exc(ExcKind::TypeError, format!("__init__() should return None, not '{}'", result.type_name())));
            }
        }
        return Ok(Value::Exc(exc));
    }
    let instance = Rc::new(Instance { class: class.clone(), dict: RefCell::new(AttrMap::default()) });
    let receiver = Value::Instance(instance);
    match user_function(class, "__init__") {
        Some(init) => {
            let mut call_args = vec![receiver.clone()];
            call_args.extend(args);
            let result = interp.call(init, call_args, kw)?;
            if !matches!(result, Value::None) {
                return Err(interp
                    .exc(ExcKind::TypeError, format!("__init__() should return None, not '{}'", result.type_name())));
            }
        }
        None => match class.dataclass_info() {
            Some(info) if info.init => dataclass_init(interp, class, &info, &receiver, args, kw)?,
            _ => {
                if !args.is_empty() || !kw.is_empty() {
                    return Err(interp.exc(ExcKind::TypeError, format!("{}() takes no arguments", class.name)));
                }
            }
        },
    }
    Ok(receiver)
}

/// A function (or other callable) defined for `name` in the class or its bases.
fn user_function(class: &ClassObj, name: &str) -> Option<Value> {
    class.lookup(name)
}

// ------------------------------------------------------------------ attributes

fn bind(interp: &mut Interp, attr: Value, receiver: &Value, class: &Rc<ClassObj>) -> R<Value> {
    Ok(match &attr {
        Value::Func(_) => Value::Bound(Rc::new((receiver.clone(), attr))),
        Value::Obj(o) => match &**o {
            Obj::StaticMethod(f) => f.clone(),
            Obj::ClassMethod(f) => Value::Bound(Rc::new((Value::Class(class.clone()), f.clone()))),
            Obj::Property(get, _) => return interp.call(get.clone(), vec![receiver.clone()], Vec::new()),
            Obj::Cached(..) => Value::Bound(Rc::new((receiver.clone(), attr.clone()))),
            _ => attr,
        },
        _ => attr,
    })
}

pub fn instance_attr(interp: &mut Interp, receiver: &Value, inst: &Rc<Instance>, name: &str) -> R<Value> {
    let class_attr = inst.class.lookup(name);
    if let Some(attr) = &class_attr
        && let Value::Obj(o) = attr
        && matches!(&**o, Obj::Property(..))
    {
        return bind(interp, attr.clone(), receiver, &inst.class);
    }
    if let Some(v) = inst.dict.borrow().get(name) {
        return Ok(v.clone());
    }
    if let Some(attr) = class_attr {
        return bind(interp, attr, receiver, &inst.class);
    }
    match name {
        "__class__" => return Ok(Value::Class(inst.class.clone())),
        "__dict__" => return unsupported("instance __dict__"),
        _ => {}
    }
    if let Some(getattr) = inst.class.lookup("__getattr__") {
        return interp.call(getattr, vec![receiver.clone(), Value::str(name)], Vec::new());
    }
    if name.starts_with("__") && name.ends_with("__") {
        return unsupported(format!("attribute {name}"));
    }
    Err(interp.exc(ExcKind::AttributeError, format!("'{}' object has no attribute '{name}'", inst.class.name)))
}

pub fn class_attr(interp: &mut Interp, class: &Rc<ClassObj>, name: &str) -> R<Value> {
    match name {
        "__name__" => return Ok(Value::Str(class.name.clone())),
        "__qualname__" => {
            return match &class.qualname {
                Some(q) => Ok(Value::Str(q.clone())),
                None => unsupported("qualified name of a nested class"),
            };
        }
        "__module__" => return Ok(Value::str("__main__")),
        "__doc__" if class.dict.borrow().get("__doc__").is_none() => return Ok(Value::None),
        _ => {}
    }
    if let Some(attr) = class.lookup(name) {
        Ok(match &attr {
            Value::Obj(o) => match &**o {
                Obj::StaticMethod(f) => f.clone(),
                Obj::ClassMethod(f) => Value::Bound(Rc::new((Value::Class(class.clone()), f.clone()))),
                _ => attr,
            },
            _ => attr,
        })
    } else {
        if name.starts_with("__") && name.ends_with("__") {
            return unsupported(format!("class attribute {name}"));
        }
        Err(interp.exc(ExcKind::AttributeError, format!("type object '{}' has no attribute '{name}'", class.name)))
    }
}

/// Attributes of instances of user exception classes.
pub fn exception_attr(interp: &mut Interp, receiver: &Value, exc: &Rc<ExcObj>, name: &str) -> R<Option<Value>> {
    if let Some(v) = exc.user_attr(name) {
        return Ok(Some(v));
    }
    let Some(class) = &exc.class else { return Ok(None) };
    match class.lookup(name) {
        Some(attr) => Ok(Some(bind(interp, attr, receiver, class)?)),
        None if name == "__class__" => Ok(Some(Value::Class(class.clone()))),
        None => Ok(None),
    }
}

pub fn set_instance_attr(
    interp: &mut Interp,
    inst: &Rc<Instance>,
    receiver: &Value,
    name: &str,
    value: Value,
) -> R<()> {
    if let Some(attr) = inst.class.lookup(name)
        && let Value::Obj(o) = &attr
        && let Obj::Property(_, setter) = &**o
    {
        return match setter {
            Some(s) => interp.call(s.clone(), vec![receiver.clone(), value], Vec::new()).map(|_| ()),
            None => Err(interp.exc_inexact(
                ExcKind::AttributeError,
                format!("property '{name}' of '{}' object has no setter", inst.class.name),
            )),
        };
    }
    if name.starts_with("__") && name.ends_with("__") {
        return unsupported(format!("assigning {name}"));
    }
    inst.dict.borrow_mut().insert(Rc::from(name), value);
    Ok(())
}

pub fn set_class_attr(class: &Rc<ClassObj>, name: &str, value: Value) -> R<()> {
    if name.starts_with("__") && name.ends_with("__") {
        return unsupported(format!("assigning class attribute {name}"));
    }
    set_owner(&value, &Rc::downgrade(class));
    class.dict.borrow_mut().insert(Rc::from(name), value);
    Ok(())
}

pub fn set_exception_attr(exc: &Rc<ExcObj>, name: &str, value: Value) -> R<()> {
    if exc.class.is_none() {
        return unsupported("attributes on builtin exception instances");
    }
    if matches!(name, "args" | "__cause__" | "__context__" | "__traceback__") || name.starts_with("__") {
        return unsupported(format!("assigning exception attribute {name}"));
    }
    let mut dict = exc.dict.borrow_mut();
    match dict.iter_mut().find(|(k, _)| &**k == name) {
        Some(slot) => slot.1 = value,
        None => dict.push((Rc::from(name), value)),
    }
    Ok(())
}

// ------------------------------------------------------------------ super()

pub fn make_super(interp: &mut Interp, owner: Option<Rc<ClassObj>>, first: Option<Value>) -> R<Value> {
    let (Some(owner), Some(first)) = (owner, first) else {
        return unsupported("super() outside a method");
    };
    Ok(Value::Obj(Rc::new(Obj::Super(owner, first)))).inspect(|v| {
        let _ = interp;
    })
}

fn receiver_class(v: &Value) -> Option<Rc<ClassObj>> {
    match v {
        Value::Instance(i) => Some(i.class.clone()),
        Value::Class(c) => Some(c.clone()),
        Value::Exc(e) => e.class.clone(),
        _ => None,
    }
}

pub fn super_attr(interp: &mut Interp, owner: &Rc<ClassObj>, receiver: &Value, name: &str) -> R<Value> {
    let Some(class) = receiver_class(receiver) else {
        return unsupported("super() with this receiver");
    };
    let mut chain = vec![class.clone()];
    chain.extend(class.mro.iter().cloned());
    let Some(pos) = chain.iter().position(|c| Rc::ptr_eq(c, owner)) else {
        return unsupported("super() receiver outside the owner hierarchy");
    };
    for c in &chain[pos + 1..] {
        if let Some(attr) = c.dict.borrow().get(name).cloned() {
            return match receiver {
                Value::Class(_) => Ok(match &attr {
                    Value::Obj(o) => match &**o {
                        Obj::ClassMethod(f) => Value::Bound(Rc::new((receiver.clone(), f.clone()))),
                        Obj::StaticMethod(f) => f.clone(),
                        _ => attr,
                    },
                    _ => attr,
                }),
                _ => bind(interp, attr, receiver, &class),
            };
        }
    }
    // Falling through to object / the builtin exception base.
    match (name, receiver) {
        ("__init__", Value::Exc(_)) => Ok(Value::Builtin("BaseException.__init__").bound_to(receiver)),
        ("__init__", _) => Ok(Value::Builtin("object.__init__").bound_to(receiver)),
        ("__str__" | "__repr__", Value::Exc(_)) => {
            Ok(Value::Builtin(if name == "__str__" { "BaseException.__str__" } else { "BaseException.__repr__" })
                .bound_to(receiver))
        }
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
    let mut args = args.into_iter();
    let receiver = args.next().unwrap_or(Value::None);
    match (name, &receiver) {
        ("BaseException.__init__", Value::Exc(e)) => {
            *e.args.borrow_mut() = args.collect();
            Ok(Value::None)
        }
        ("BaseException.__str__", Value::Exc(e)) => Ok(Value::string(e.text())),
        ("object.__init__", _) => {
            if args.next().is_some() {
                return Err(interp.exc(
                    ExcKind::TypeError,
                    "object.__init__() takes exactly one argument (the instance to initialize)",
                ));
            }
            Ok(Value::None)
        }
        _ => unsupported(format!("base method {name}")),
    }
}

// ------------------------------------------------------------------ special methods

/// Call a special method defined by the receiver's user class. `None` if not defined.
pub fn call_special(interp: &mut Interp, receiver: &Value, name: &str, args: Vec<Value>) -> R<Option<Value>> {
    let class = match receiver {
        Value::Instance(i) => i.class.clone(),
        Value::Exc(e) => match &e.class {
            Some(c) => c.clone(),
            None => return Ok(None),
        },
        _ => return Ok(None),
    };
    let Some(method) = class.lookup(name) else { return Ok(None) };
    let callee = bind(interp, method, receiver, &class)?;
    Ok(Some(interp.call(callee, args, Vec::new())?))
}

pub fn has_special(receiver: &Value, name: &str) -> bool {
    match receiver {
        Value::Instance(i) => i.class.lookup(name).is_some(),
        Value::Exc(e) => e.class.as_ref().is_some_and(|c| c.lookup(name).is_some()),
        _ => false,
    }
}

pub fn to_str(interp: &mut Interp, v: &Value) -> R<Option<String>> {
    if has_special(v, "__str__") {
        return match call_special(interp, v, "__str__", Vec::new())? {
            Some(Value::Str(s)) => Ok(Some(s.to_string())),
            Some(other) => {
                Err(interp.exc(ExcKind::TypeError, format!("__str__ returned non-string (type {})", other.type_name())))
            }
            None => Ok(None),
        };
    }
    if let Value::Instance(_) = v {
        return repr(interp, v).map(Some);
    }
    Ok(None)
}

pub fn repr(interp: &mut Interp, v: &Value) -> R<String> {
    if has_special(v, "__repr__") {
        return match call_special(interp, v, "__repr__", Vec::new())? {
            Some(Value::Str(s)) => Ok(s.to_string()),
            Some(other) => {
                Err(interp
                    .exc(ExcKind::TypeError, format!("__repr__ returned non-string (type {})", other.type_name())))
            }
            None => unreachable!(),
        };
    }
    if let Value::Instance(inst) = v
        && let Some(info) = inst.class.dataclass_info()
        && info.repr
    {
        let Some(qualname) = &inst.class.qualname else {
            return unsupported("repr of a dataclass defined in a function");
        };
        let mut out = format!("{qualname}(");
        let mut first = true;
        for field in info.fields.iter().filter(|f| f.repr) {
            if !first {
                out.push_str(", ");
            }
            first = false;
            let value = instance_attr(interp, v, inst, &field.name)?;
            out.push_str(&field.name);
            out.push('=');
            out.push_str(&interp.repr(&value)?);
        }
        out.push(')');
        return Ok(out);
    }
    match v {
        Value::Instance(_) => unsupported("default repr includes an address"),
        Value::Class(c) => match &c.qualname {
            Some(q) => Ok(format!("<class '__main__.{q}'>")),
            None => unsupported("repr of a nested class"),
        },
        Value::Bound(_) => unsupported("repr of a bound method"),
        _ => Ok(v.repr_string()),
    }
}

/// repr of containers holding user objects.
pub fn repr_container(interp: &mut Interp, v: &Value, out: &mut String, depth: usize) -> R<()> {
    if depth > 200 {
        return unsupported("deep repr");
    }
    match v {
        Value::List(l) => {
            let items = l.borrow().clone();
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                repr_container(interp, item, out, depth + 1)?;
            }
            out.push(']');
        }
        Value::Tuple(t) => {
            out.push('(');
            for (i, item) in t.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                repr_container(interp, item, out, depth + 1)?;
            }
            if t.len() == 1 {
                out.push(',');
            }
            out.push(')');
        }
        Value::Dict(d) => {
            if !matches!(d.borrow().kind, DictKind::Plain) {
                return unsupported("repr of a dict subclass holding user objects");
            }
            let items: Vec<(Value, Value)> = d.borrow().map.iter().map(|(k, v)| (k.0.clone(), v.clone())).collect();
            out.push('{');
            for (i, (k, val)) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                repr_container(interp, k, out, depth + 1)?;
                out.push_str(": ");
                repr_container(interp, val, out, depth + 1)?;
            }
            out.push('}');
        }
        Value::Instance(_) | Value::Class(_) | Value::Bound(_) => out.push_str(&repr(interp, v)?),
        Value::Exc(e) if e.class.is_some() => out.push_str(&exception_repr(interp, v, e)?),
        other => out.push_str(&interp.repr(other)?),
    }
    Ok(())
}

pub fn exception_repr(interp: &mut Interp, v: &Value, e: &Rc<ExcObj>) -> R<String> {
    if has_special(v, "__repr__") {
        return repr(interp, v);
    }
    let mut out = format!("{}(", e.short_name());
    let args = e.args.borrow().clone();
    for (i, a) in args.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&interp.repr(a)?);
    }
    out.push(')');
    Ok(out)
}

pub fn contains_user_objects(v: &Value, depth: usize) -> bool {
    if depth > 50 {
        return true;
    }
    match v {
        Value::Instance(_) | Value::Class(_) | Value::Bound(_) => true,
        Value::Exc(e) => e.class.is_some(),
        Value::List(l) => l.borrow().iter().any(|x| contains_user_objects(x, depth + 1)),
        Value::Tuple(t) => t.iter().any(|x| contains_user_objects(x, depth + 1)),
        Value::Dict(d) => d
            .borrow()
            .map
            .iter()
            .any(|(k, x)| contains_user_objects(&k.0, depth + 1) || contains_user_objects(x, depth + 1)),
        Value::Set(s) => s.borrow().iter().any(|k| contains_user_objects(&k.0, depth + 1)),
        _ => false,
    }
}

fn binop_names(op: BinOp) -> (&'static str, &'static str, &'static str) {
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
        _ => false,
    }
}

pub fn binop(interp: &mut Interp, op: BinOp, a: Value, b: Value) -> R<Value> {
    let (forward, reflected, symbol) = binop_names(op);
    if let Some(result) = call_special(interp, &a, forward, vec![b.clone()])?
        && !is_not_implemented(&result)
    {
        return Ok(result);
    }
    if !same_class(&a, &b)
        && let Some(result) = call_special(interp, &b, reflected, vec![a.clone()])?
        && !is_not_implemented(&result)
    {
        return Ok(result);
    }
    if !is_user(&a) && !is_user(&b) {
        return interp.binop(op, a, b);
    }
    Err(interp.exc(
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

fn reflect(op: CmpOp) -> CmpOp {
    match op {
        CmpOp::Lt => CmpOp::Gt,
        CmpOp::Gt => CmpOp::Lt,
        CmpOp::Le => CmpOp::Ge,
        CmpOp::Ge => CmpOp::Le,
        other => other,
    }
}

fn cmp_name(op: CmpOp) -> &'static str {
    match op {
        CmpOp::Eq => "__eq__",
        CmpOp::Ne => "__ne__",
        CmpOp::Lt => "__lt__",
        CmpOp::Le => "__le__",
        CmpOp::Gt => "__gt__",
        _ => "__ge__",
    }
}

fn cmp_symbol(op: CmpOp) -> &'static str {
    match op {
        CmpOp::Lt => "<",
        CmpOp::Le => "<=",
        CmpOp::Gt => ">",
        _ => ">=",
    }
}

/// One direction of a rich comparison, including generated dataclass methods.
fn try_compare(interp: &mut Interp, op: CmpOp, a: &Value, b: &Value) -> R<Option<Value>> {
    let name = cmp_name(op);
    if has_special(a, name) {
        return call_special(interp, a, name, vec![b.clone()]);
    }
    if op == CmpOp::Ne && has_special(a, "__eq__") {
        let eq = call_special(interp, a, "__eq__", vec![b.clone()])?.unwrap();
        if is_not_implemented(&eq) {
            return Ok(Some(eq));
        }
        return Ok(Some(Value::Bool(!interp.truthy(&eq)?)));
    }
    if let Value::Instance(x) = a
        && let Some(info) = x.class.dataclass_info()
    {
        let applies = match op {
            CmpOp::Eq | CmpOp::Ne => info.eq,
            _ => info.order,
        };
        if applies {
            let Value::Instance(y) = b else { return Ok(Some(not_implemented())) };
            if !Rc::ptr_eq(&x.class, &y.class) {
                return Ok(Some(not_implemented()));
            }
            let mut left = Vec::new();
            let mut right = Vec::new();
            for field in info.fields.iter().filter(|f| f.compare) {
                left.push(instance_attr(interp, a, x, &field.name)?);
                right.push(instance_attr(interp, b, y, &field.name)?);
            }
            let result = rich_compare(interp, op, &Value::tuple(left), &Value::tuple(right))?;
            return Ok(Some(Value::Bool(result)));
        }
    }
    Ok(None)
}

/// Rich comparison where at least one side is a user object.
pub fn rich_compare(interp: &mut Interp, op: CmpOp, a: &Value, b: &Value) -> R<bool> {
    if !contains_user_objects(a, 0) && !contains_user_objects(b, 0) {
        return interp.compare(op, a, b);
    }
    if let (Value::Tuple(_) | Value::List(_), Value::Tuple(_) | Value::List(_)) = (a, b) {
        return sequence_compare(interp, op, a, b);
    }
    if let Some(r) = try_compare(interp, op, a, b)?
        && !is_not_implemented(&r)
    {
        return interp.truthy(&r);
    }
    if let Some(r) = try_compare(interp, reflect(op), b, a)?
        && !is_not_implemented(&r)
    {
        return interp.truthy(&r);
    }
    match op {
        CmpOp::Eq => Ok(a.is(b)),
        CmpOp::Ne => Ok(!a.is(b)),
        _ => Err(interp.exc(
            ExcKind::TypeError,
            format!(
                "'{}' not supported between instances of '{}' and '{}'",
                cmp_symbol(op),
                a.type_name(),
                b.type_name()
            ),
        )),
    }
}

fn sequence_compare(interp: &mut Interp, op: CmpOp, a: &Value, b: &Value) -> R<bool> {
    let (x, y) = match (a, b) {
        (Value::Tuple(x), Value::Tuple(y)) => (x.to_vec(), y.to_vec()),
        (Value::List(x), Value::List(y)) => (x.borrow().clone(), y.borrow().clone()),
        _ => {
            return match op {
                CmpOp::Eq => Ok(false),
                CmpOp::Ne => Ok(true),
                _ => Err(interp.exc(
                    ExcKind::TypeError,
                    format!(
                        "'{}' not supported between instances of '{}' and '{}'",
                        cmp_symbol(op),
                        a.type_name(),
                        b.type_name()
                    ),
                )),
            };
        }
    };
    for (p, q) in x.iter().zip(y.iter()) {
        if p.is(q) {
            continue;
        }
        if !rich_compare(interp, CmpOp::Eq, p, q)? {
            return match op {
                CmpOp::Eq => Ok(false),
                CmpOp::Ne => Ok(true),
                _ => rich_compare(interp, op, p, q),
            };
        }
    }
    let (n, m) = (x.len(), y.len());
    Ok(match op {
        CmpOp::Eq => n == m,
        CmpOp::Ne => n != m,
        CmpOp::Lt => n < m,
        CmpOp::Le => n <= m,
        CmpOp::Gt => n > m,
        _ => n >= m,
    })
}

// ------------------------------------------------------------------ decorators & dataclasses

pub fn dataclass(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let mut flags = (true, true, true, false);
    for (name, slot) in [("init", 0), ("repr", 1), ("eq", 2), ("order", 3)] {
        if let Some(v) = take_kw(&mut kw, name) {
            let b = v.truthy();
            match slot {
                0 => flags.0 = b,
                1 => flags.1 = b,
                2 => flags.2 = b,
                _ => flags.3 = b,
            }
        }
    }
    for name in ["frozen", "unsafe_hash", "slots", "kw_only", "match_args", "weakref_slot"] {
        if let Some(v) = take_kw(&mut kw, name) {
            let default_true = name == "match_args";
            if v.truthy() != default_true {
                return unsupported(format!("dataclass({name}=...)"));
            }
        }
    }
    no_kw(&kw, "dataclass")?;
    match args.into_iter().next() {
        None => Ok(Value::Obj(Rc::new(Obj::DataclassDecorator(flags.0, flags.1, flags.2, flags.3)))),
        Some(Value::Class(c)) => apply_dataclass(interp, c, flags),
        Some(_) => unsupported("dataclass on a non-class"),
    }
}

pub fn apply_dataclass(interp: &mut Interp, class: Rc<ClassObj>, flags: (bool, bool, bool, bool)) -> R<Value> {
    let (init, repr, eq, order) = flags;
    if order && !eq {
        return Err(interp.exc(ExcKind::ValueError, "eq must be true if order is true"));
    }
    let mut fields: Vec<DataclassField> = Vec::new();
    for base in class.mro.iter().rev() {
        if let Some(info) = base.dataclass_info() {
            for f in &info.fields {
                match fields.iter_mut().find(|x| x.name == f.name) {
                    Some(slot) => *slot = f.clone(),
                    None => fields.push(f.clone()),
                }
            }
        }
    }
    let Some(annotations) = class_fields(&class) else {
        return unsupported("dataclass annotations");
    };
    for (name, special) in annotations {
        if special {
            return unsupported("ClassVar/InitVar dataclass fields");
        }
        let class_value = class.dict.borrow().get(&name).cloned();
        let mut field =
            DataclassField { name: name.clone(), default: None, factory: None, init: true, repr: true, compare: true };
        match class_value {
            Some(Value::Obj(o)) if matches!(&*o, Obj::FieldSpec(_)) => {
                let Obj::FieldSpec(spec) = &*o else { unreachable!() };
                field.default = spec.default.clone();
                field.factory = spec.factory.clone();
                field.init = spec.init;
                field.repr = spec.repr;
                field.compare = spec.compare;
                match &spec.default {
                    Some(d) => {
                        class.dict.borrow_mut().insert(name.clone(), d.clone());
                    }
                    None => {
                        class.dict.borrow_mut().shift_remove(&name);
                    }
                }
            }
            Some(v) => {
                if matches!(v, Value::List(_) | Value::Dict(_) | Value::Set(_)) {
                    return Err(interp.exc_inexact(
                        ExcKind::ValueError,
                        format!(
                            "mutable default {} for field {name} is not allowed: use default_factory",
                            v.type_name()
                        ),
                    ));
                }
                field.default = Some(v);
            }
            None => {}
        }
        match fields.iter_mut().find(|x| x.name == name) {
            Some(slot) => *slot = field,
            None => fields.push(field),
        }
    }
    let mut seen_default = false;
    for f in fields.iter().filter(|f| f.init) {
        let has_default = f.default.is_some() || f.factory.is_some();
        if seen_default && !has_default {
            return Err(interp.exc_inexact(
                ExcKind::TypeError,
                format!("non-default argument '{}' follows default argument", f.name),
            ));
        }
        seen_default |= has_default;
    }
    let own = |n: &str| class.dict.borrow().contains_key(n);
    let info = DataclassInfo {
        fields,
        init: init && !own("__init__"),
        repr: repr && !own("__repr__"),
        eq: eq && !own("__eq__"),
        order,
    };
    *class.dataclass.borrow_mut() = Some(Rc::new(info));
    Ok(Value::Class(class))
}

thread_local! {
    static CLASS_FIELDS: RefCell<Vec<(std::rc::Weak<ClassObj>, Vec<(Rc<str>, bool)>)>> = const { RefCell::new(Vec::new()) };
}

pub fn record_fields(class: &Rc<ClassObj>, fields: &[(Rc<str>, bool)]) {
    CLASS_FIELDS.with(|all| all.borrow_mut().push((Rc::downgrade(class), fields.to_vec())));
}

fn class_fields(class: &Rc<ClassObj>) -> Option<Vec<(Rc<str>, bool)>> {
    CLASS_FIELDS.with(|all| {
        all.borrow().iter().find(|(w, _)| w.upgrade().is_some_and(|c| Rc::ptr_eq(&c, class))).map(|(_, f)| f.clone())
    })
}

fn dataclass_init(
    interp: &mut Interp,
    class: &Rc<ClassObj>,
    info: &DataclassInfo,
    receiver: &Value,
    args: Vec<Value>,
    kw: Kw,
) -> R<()> {
    let Value::Instance(inst) = receiver else { unreachable!() };
    let params: Vec<&DataclassField> = info.fields.iter().filter(|f| f.init).collect();
    if args.len() > params.len() {
        return Err(interp.exc_inexact(
            ExcKind::TypeError,
            format!(
                "{}.__init__() takes {} positional arguments but {} were given",
                class.name,
                params.len() + 1,
                args.len() + 1
            ),
        ));
    }
    let mut values: Vec<Option<Value>> = vec![None; params.len()];
    for (i, a) in args.into_iter().enumerate() {
        values[i] = Some(a);
    }
    for (name, v) in kw {
        match params.iter().position(|p| p.name == name) {
            Some(i) if values[i].is_some() => {
                return Err(interp.exc_inexact(
                    ExcKind::TypeError,
                    format!("{}.__init__() got multiple values for argument '{name}'", class.name),
                ));
            }
            Some(i) => values[i] = Some(v),
            None => {
                return Err(interp.exc_inexact(
                    ExcKind::TypeError,
                    format!("{}.__init__() got an unexpected keyword argument '{name}'", class.name),
                ));
            }
        }
    }
    let missing: Vec<&Rc<str>> = params
        .iter()
        .zip(&values)
        .filter(|(p, v)| v.is_none() && p.default.is_none() && p.factory.is_none())
        .map(|(p, _)| &p.name)
        .collect();
    if !missing.is_empty() {
        let message = if missing.len() == 1 {
            format!("{}.__init__() missing 1 required positional argument: '{}'", class.name, missing[0])
        } else {
            let quoted: Vec<String> = missing.iter().map(|m| format!("'{m}'")).collect();
            let (last, rest) = quoted.split_last().unwrap();
            let list = if rest.len() == 1 {
                format!("{} and {last}", rest[0])
            } else {
                format!("{}, and {last}", rest.join(", "))
            };
            format!("{}.__init__() missing {} required positional arguments: {list}", class.name, missing.len())
        };
        return Err(interp.exc(ExcKind::TypeError, message));
    }
    for (p, v) in params.iter().zip(values) {
        let value = match v {
            Some(v) => v,
            None => match (&p.default, &p.factory) {
                (Some(d), _) => d.clone(),
                (None, Some(f)) => interp.call(f.clone(), Vec::new(), Vec::new())?,
                _ => unreachable!(),
            },
        };
        inst.dict.borrow_mut().insert(p.name.clone(), value);
    }
    for f in info.fields.iter().filter(|f| !f.init) {
        let value = match (&f.default, &f.factory) {
            (Some(d), _) => d.clone(),
            (None, Some(fac)) => interp.call(fac.clone(), Vec::new(), Vec::new())?,
            _ => continue,
        };
        inst.dict.borrow_mut().insert(f.name.clone(), value);
    }
    Ok(())
}

pub fn field(interp: &mut Interp, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    if !args.is_empty() {
        return Err(interp.exc_inexact(ExcKind::TypeError, "field() takes 0 positional arguments"));
    }
    let default = take_kw(&mut kw, "default");
    let factory = take_kw(&mut kw, "default_factory");
    if default.is_some() && factory.is_some() {
        return Err(interp.exc(ExcKind::ValueError, "cannot specify both default and default_factory"));
    }
    let flag = |kw: &mut Kw, n: &str| take_kw(kw, n).is_none_or(|v| v.truthy());
    let init = flag(&mut kw, "init");
    let repr = flag(&mut kw, "repr");
    let compare = flag(&mut kw, "compare");
    for ignored in ["metadata", "hash", "doc"] {
        take_kw(&mut kw, ignored);
    }
    if take_kw(&mut kw, "kw_only").is_some_and(|v| v.truthy()) {
        return unsupported("kw_only dataclass fields");
    }
    no_kw(&kw, "field")?;
    Ok(Value::Obj(Rc::new(Obj::FieldSpec(DataclassField {
        name: Rc::from(""),
        default,
        factory,
        init,
        repr,
        compare,
    }))))
}

pub fn asdict(interp: &mut Interp, v: &Value, tuple: bool) -> R<Value> {
    match v {
        Value::Instance(inst) if inst.class.dataclass_info().is_some() => {
            let info = inst.class.dataclass_info().unwrap();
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
        Value::List(l) => {
            let items = l.borrow().clone();
            let mut out = Vec::new();
            for i in &items {
                out.push(asdict(interp, i, tuple)?);
            }
            Ok(Value::list(out))
        }
        Value::Tuple(t) => {
            let mut out = Vec::new();
            for i in t.iter() {
                out.push(asdict(interp, i, tuple)?);
            }
            Ok(Value::tuple(out))
        }
        Value::Dict(d) => {
            if !matches!(d.borrow().kind, DictKind::Plain) {
                return unsupported("asdict of a dict subclass");
            }
            let items: Vec<(Value, Value)> = d.borrow().map.iter().map(|(k, v)| (k.0.clone(), v.clone())).collect();
            let mut map = Map::default();
            for (k, val) in items {
                let k = asdict(interp, &k, tuple)?;
                let val = asdict(interp, &val, tuple)?;
                map.insert(interp.key(k)?, val);
            }
            Ok(Value::dict(map))
        }
        Value::Instance(_) => unsupported("deep-copying a user object in asdict"),
        other => Ok(other.clone()),
    }
}

/// `functools.lru_cache` / cache.
pub fn cached_call(
    interp: &mut Interp,
    func: &Value,
    cache: &RefCell<indexmap::IndexMap<Key, Value>>,
    maxsize: Option<usize>,
    args: Vec<Value>,
    kw: Kw,
) -> R<Value> {
    if !kw.is_empty() {
        return unsupported("keyword arguments to a cached function");
    }
    let key = Value::tuple(args.clone());
    if !is_hashable(&key) {
        return Err(interp.exc_inexact(ExcKind::TypeError, "unhashable argument to a cached function"));
    }
    let key = interp.key(key)?;
    {
        let mut c = cache.borrow_mut();
        if let Some(index) = c.get_index_of(&key) {
            let value = c[index].clone();
            if maxsize.is_some() {
                let last = c.len() - 1;
                c.move_index(index, last);
            }
            return Ok(value);
        }
    }
    let value = interp.call(func.clone(), args, Vec::new())?;
    let mut c = cache.borrow_mut();
    if maxsize == Some(0) {
        return Ok(value);
    }
    c.insert(key, value.clone());
    if let Some(max) = maxsize
        && c.len() > max
    {
        c.shift_remove_index(0);
    }
    Ok(value)
}

pub fn isinstance_class(v: &Value, class: &Rc<ClassObj>) -> bool {
    match v {
        Value::Instance(i) => i.class.is_subclass(class),
        Value::Exc(e) => e.class.as_ref().is_some_and(|c| c.is_subclass(class)),
        _ => false,
    }
}

pub fn exception_class_matches(exc: &ExcObj, class: &Rc<ClassObj>) -> bool {
    exc.class.as_ref().is_some_and(|c| c.is_subclass(class))
}

pub fn check_ex(e: Ex) -> Ex {
    e
}
