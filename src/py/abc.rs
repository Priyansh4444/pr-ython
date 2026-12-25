//! `abc`: classes whose metaclass is `ABCMeta`, which cannot be instantiated while they have
//! abstract methods.

use super::attrs::{AttrMap, intern};
use super::builtins::{Kw, no_kw};
use super::interp::{Interp, R, unsupported};
use super::named::Layout;
use super::objects::Obj;
use super::shared::Text;
use super::value::{ClassObj, ExcKind, Function, Value};
use std::cell::RefCell;
use std::rc::{Rc, Weak};

thread_local! {
    /// The functions `abstractmethod` marked.
    static MARKED: RefCell<Vec<Weak<Function>>> = const { RefCell::new(Vec::new()) };
    static BASE: Rc<ClassObj> = {
        let mut dict = AttrMap::default();
        let doc = "Helper class that provides a standard way to create an ABC using\ninheritance.\n";
        dict.insert(&intern("__doc__"), Value::str(doc));
        let name = intern("ABC");
        let mut class = ClassObj::new(name.clone(), "abc", Some(name), Vec::new(), dict, Layout::Object);
        super::slots::restrict(&class, Vec::new());
        class.abstracts = Some(Vec::new());
        Rc::new(class)
    };
}

/// `abc.ABC`.
pub fn base() -> Rc<ClassObj> {
    BASE.with(Rc::clone)
}

pub fn function(name: &str, args: Vec<Value>, kw: &Kw) -> R<Value> {
    no_kw(kw, name)?;
    if name == "register" {
        return register(args);
    }
    match (name, <[Value; 1]>::try_from(args)) {
        ("abstractmethod", Ok([Value::Func(function)])) => {
            // Something may have copied its attributes already, without the mark.
            if Rc::strong_count(&function) > 1 {
                return unsupported("abstractmethod of a function that is also used elsewhere");
            }
            MARKED.with_borrow_mut(|marked| {
                marked.retain(|function| function.strong_count() != 0);
                marked.push(Rc::downgrade(&function));
            });
            Ok(Value::Func(function))
        }
        _ => unsupported(format!("abc.{name} of this object")),
    }
}

/// `Abstract.register(other)`: from now on `other` counts as derived from the class.
fn register(args: Vec<Value>) -> R<Value> {
    let Ok([Value::Class(class), other]) = <[Value; 2]>::try_from(args) else {
        return unsupported("register() with these arguments");
    };
    if !matches!(other, Value::Class(_) | Value::Type(_) | Value::Builtin(&"complex")) {
        return unsupported("register() of this object");
    }
    for base in std::iter::once(&class).chain(&class.mro) {
        base.registered.borrow_mut().push(other.clone());
    }
    Ok(other)
}

/// Whether a class attribute has `__isabstractmethod__` set.
fn is_abstract(value: &Value) -> bool {
    match value {
        // `wraps` copies the mark along with the other attributes.
        Value::Func(function) => {
            MARKED.with_borrow(|marked| marked.iter().any(|known| std::ptr::eq(known.as_ptr(), Rc::as_ptr(function))))
                || function.wrapped.borrow().as_ref().is_some_and(is_abstract)
        }
        Value::Builtin(name) => **name == super::abcs::ABSTRACT,
        Value::Obj(obj) => match &**obj {
            Obj::StaticMethod(function)
            | Obj::ClassMethod(function)
            | Obj::Cached(function, ..)
            | Obj::CachedProperty(function) => is_abstract(function),
            Obj::Context(manager) => manager.function().is_some_and(is_abstract),
            Obj::Property(get, set) => is_abstract(get) || set.as_ref().is_some_and(is_abstract),
            _ => false,
        },
        _ => false,
    }
}

/// Whether a class with these bases and keywords has the metaclass `ABCMeta`.
pub fn metaclass(bases: &[Value], keywords: &[(Text, Value)]) -> R<bool> {
    let mut abstract_base = bases.iter().any(|base| matches!(base, Value::Class(class) if class.abstracts.is_some()));
    for (name, value) in keywords {
        match (&**name, value) {
            ("metaclass", Value::Builtin(name)) if **name == "abc.ABCMeta" => abstract_base = true,
            _ => return unsupported("class keyword arguments (metaclasses)"),
        }
    }
    Ok(abstract_base)
}

/// Gives a class whose metaclass is `ABCMeta` the names of its abstract methods.
pub fn set_abstracts(class: &mut ClassObj, bases: &[Rc<ClassObj>]) {
    let dict = class.dict.borrow();
    let mut names: Vec<Text> =
        dict.keys().zip(dict.values()).filter(|(_, value)| is_abstract(value)).map(|(name, _)| name.clone()).collect();
    drop(dict);
    for base in bases {
        for name in base.abstracts.iter().flatten() {
            if !names.contains(name) && class.lookup(name).is_some_and(|value| is_abstract(&value)) {
                names.push(name.clone());
            }
        }
    }
    names.sort();
    class.abstracts = Some(names);
}

/// The error of instantiating a class with abstract methods.
pub fn check_instantiable(class: &ClassObj) -> R<()> {
    let Some(names) = class.abstracts.as_ref().filter(|names| !names.is_empty()) else { return Ok(()) };
    let listed = names.iter().map(|name| format!("'{name}'")).collect::<Vec<_>>().join(", ");
    let plural = if names.len() == 1 { "" } else { "s" };
    let message = format!(
        "Can't instantiate abstract class {} without an implementation for abstract method{plural} {listed}",
        class.name
    );
    Err(Interp::exc(ExcKind::TypeError, message))
}

/// Whether classes with the metaclass `ABCMeta` get an attribute of this name from it.
pub fn of_metaclass(name: &str) -> bool {
    matches!(name, "register" | "_abc_impl" | "_dump_registry" | "_abc_registry_clear" | "_abc_caches_clear")
}
