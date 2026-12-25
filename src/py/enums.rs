//! `enum`: classes whose attributes are their only instances.
//!
//! A member is an `Instance` with the attributes `CPython` gives it. One of a class that is also
//! based on `int`, `str` or `float` has that value under a name no program can spell; whatever
//! takes a number or a string asks `plain` for it.

use super::ast::{BinOp, ClassDef, Expr, Stmt, StmtKind};
use super::attrs::{AttrMap, intern, is_special};
use super::builtins::{Kw, no_kw, py_isspace, take_kw};
use super::interp::{Ex, Flow, Frame, Interp, Iter, R, int_like, take_user_eq, unsupported};
use super::modules::through_library;
use super::named::Layout;
use super::objects::Obj;
use super::shared::Text;
use super::value::{
    ClassObj, Dict, DictKind, ExcKind, Instance, Key, KeyRef, Map, TypeKind, Value, is_hashable, py_eq,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// What a member of a class with a data type is as a plain value.
const PLAIN: &str = "\0plain";

/// What makes a class an enumeration.
#[derive(Debug)]
pub struct Enumeration {
    /// The data type that members are too.
    pub mixin: Option<TypeKind>,
    /// Whether `str` and `format` show the plain value, as with `IntEnum` and `StrEnum`.
    shows_plain: bool,
    flag: Option<Boundary>,
    /// Members by name, aliases included, and by value.
    members: Rc<RefCell<Dict>>,
    values: Rc<RefCell<Dict>>,
    /// The names of the members that are no aliases.
    names: RefCell<Vec<Text>>,
    /// The bits of all members, and of those with a single one.
    mask: Cell<i64>,
    singles: Cell<i64>,
}

/// What becomes of the bits that a flag has no members for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Boundary {
    Strict,
    Keep,
}

/// Where `auto()` gets its values.
#[derive(Clone, Copy)]
enum Next {
    Increment,
    Bit,
    Lower,
}

thread_local! {
    /// Whether a class made so far has members that are numbers or strings too.
    static MIXED: Cell<bool> = const { Cell::new(false) };
    /// Whether the program can come across such members.
    static DOUBTFUL: Cell<bool> = const { Cell::new(false) };
    static BASES: RefCell<Vec<Rc<ClassObj>>> = const { RefCell::new(Vec::new()) };
}

/// Attributes of numbers and strings, which a member of the same name would compete with.
#[rustfmt::skip]
const DATA_ATTRS: &[&str] = &[
    "as_integer_ratio", "bit_count", "bit_length", "capitalize", "casefold", "center", "conjugate", "count",
    "denominator", "encode", "endswith", "expandtabs", "find", "format", "format_map", "from_bytes", "from_number",
    "fromhex", "hex", "imag", "index", "is_integer", "isalnum", "isalpha", "isascii", "isdecimal", "isdigit",
    "isidentifier", "islower", "isnumeric", "isprintable", "isspace", "istitle", "isupper", "join", "ljust", "lower",
    "lstrip", "maketrans", "numerator", "partition", "real", "removeprefix", "removesuffix", "replace", "rfind",
    "rindex", "rjust", "rpartition", "rsplit", "rstrip", "split", "splitlines", "startswith", "strip", "swapcase",
    "title", "to_bytes", "translate", "upper", "zfill",
];

impl Enumeration {
    fn new(mixin: Option<TypeKind>, shows_plain: bool, flag: Option<Boundary>) -> Self {
        let dict = || Rc::new(RefCell::new(Dict { map: Map::default(), kind: DictKind::Plain }));
        Self {
            mixin,
            shows_plain,
            flag,
            members: dict(),
            values: dict(),
            names: RefCell::default(),
            mask: Cell::new(0),
            singles: Cell::new(0),
        }
    }

    pub const fn is_flag(&self) -> bool {
        self.flag.is_some()
    }

    /// Every member but the aliases, in the order of their definition.
    pub fn listed(&self) -> Vec<Value> {
        let members = self.members.borrow();
        self.names
            .borrow()
            .iter()
            .filter_map(|name| members.map.get(&KeyRef(&Value::Str(name.clone()))).cloned())
            .collect()
    }

    /// Adds a member by its value, unless there is one, and returns the one there is.
    fn record(&self, value: Value, member: Value) -> Value {
        let mut values = self.values.borrow_mut();
        if let Some(known) = values.map.get(&KeyRef(&value)) {
            return known.clone();
        }
        values.map.insert(Key(value), member.clone());
        member
    }

    /// The member with this value.
    fn find(&self, value: &Value) -> R<Option<Value>> {
        let found = if is_hashable(value) {
            self.values.borrow().map.get(&KeyRef(value)).cloned()
        } else {
            self.members
                .borrow()
                .map
                .values()
                .find(|member| own_value(member).is_some_and(|own| py_eq(&own, value)))
                .cloned()
        };
        if take_user_eq() { unsupported("an enum whose values have an __eq__") } else { Ok(found) }
    }
}

// ------------------------------------------------------------------ members as values

pub fn of(class: &ClassObj) -> Option<&Enumeration> {
    match &class.layout {
        Layout::Enum(info) => Some(info),
        _ => None,
    }
}

fn member(value: &Value) -> Option<(&Rc<Instance>, &Enumeration)> {
    let Value::Instance(inst) = value else { return None };
    Some((inst, of(&inst.class)?))
}

pub fn is_member(value: &Value) -> bool {
    member(value).is_some()
}

/// What members hash by that have no data type: their name.
fn name_of(value: &Value) -> Option<Value> {
    member(value)?.0.dict.borrow().get("_name_").cloned()
}

/// What stands for a member where it is hashed.
pub fn hashed_by(value: &Value) -> Option<Value> {
    plain(value).or_else(|| name_of(value))
}

/// Whether there may be values that are numbers or strings without looking like it.
pub fn mixed() -> bool {
    MIXED.with(Cell::get)
}

/// Says that there may be such values.
pub fn mix() {
    MIXED.with(|mixed| mixed.set(true));
}

/// Whether an error may be about a value that is a number or string without looking like it.
pub fn doubtful() -> bool {
    DOUBTFUL.with(Cell::get)
}

/// The number or string that a member is too.
pub fn plain(value: &Value) -> Option<Value> {
    match value {
        Value::Instance(inst) => plain_of(inst),
        Value::Obj(object) => object.plain(),
        _ => None,
    }
}

pub fn plain_of(inst: &Instance) -> Option<Value> {
    of(&inst.class)?.mixin?;
    inst.dict.borrow().get(PLAIN).cloned()
}

/// The integer or string a value is, also as a member.
pub fn resolved(value: &Value) -> std::borrow::Cow<'_, Value> {
    plain(value).map_or(std::borrow::Cow::Borrowed(value), std::borrow::Cow::Owned)
}

/// Both operands as plain values, if one is a member with such a value.
pub fn plain_pair(a: &Value, b: &Value) -> Option<(Value, Value)> {
    let (left, right) = (plain(a), plain(b));
    (left.is_some() || right.is_some()).then(|| (left.unwrap_or_else(|| a.clone()), right.unwrap_or_else(|| b.clone())))
}

/// Whether the hash of a member is that of a string, which is another one in every run.
pub fn hashes_as_text(value: &Value) -> bool {
    member(value).is_some_and(|(inst, info)| {
        !info.is_flag() && matches!(info.mixin, None | Some(TypeKind::Str)) && !inst.class.has_special("__eq__")
    })
}

/// Replaces the arguments that are members of a class with a data type by their plain values,
/// also those in a list or tuple where `deep`. Returns whether there were any.
pub fn unwrap_args(args: &mut [Value], kw: &mut Kw, deep: bool) -> bool {
    let mut found = false;
    for arg in args.iter_mut().chain(kw.iter_mut().map(|(_, value)| value)) {
        let items = match arg {
            Value::List(items) if deep => items.borrow().clone(),
            Value::Tuple(items) if deep => items.to_vec(),
            _ => Vec::new(),
        };
        let plain = if items.iter().any(|item| plain(item).is_some()) {
            let items = items.iter().map(|item| resolved(item).into_owned()).collect();
            Some(if matches!(arg, Value::List(_)) { Value::list(items) } else { Value::tuple(items) })
        } else {
            plain(arg)
        };
        if let Some(plain) = plain {
            *arg = plain;
            found = true;
        }
    }
    found
}

/// The result of a function that got plain values for members, which an error could show.
pub fn unwrapped<T>(result: R<T>) -> R<T> {
    match result {
        Err(Ex::Py(_)) => unsupported("an error about an enum member"),
        result => result,
    }
}

fn own_value(member: &Value) -> Option<Value> {
    let Value::Instance(inst) = member else { return None };
    inst.dict.borrow().get("_value_").cloned()
}

fn bits(member: &Value) -> i64 {
    own_value(member).as_ref().and_then(int_like).unwrap_or_default()
}

fn own_name(member: &Value) -> Option<Text> {
    let Value::Instance(inst) = member else { return None };
    match inst.dict.borrow().get("_name_") {
        Some(Value::Str(name)) => Some(name.clone()),
        _ => None,
    }
}

// ------------------------------------------------------------------ how they show

pub fn class_repr(class: &ClassObj, info: &Enumeration) -> String {
    let kind = if info.is_flag() { "flag" } else { "enum" };
    format!("<{kind} {}>", Value::Str(class.name.clone()).repr_string())
}

/// `Enum.__repr__`.
pub fn repr(interp: &mut Interp, value: &Value) -> R<String> {
    let Some((inst, _)) = member(value) else { return unsupported("repr of an enum member") };
    let shown = through_library(interp.repr(&own_value(value).unwrap_or(Value::None)))?;
    let class = &inst.class.name;
    Ok(own_name(value).map_or_else(|| format!("<{class}: {shown}>"), |name| format!("<{class}.{name}: {shown}>")))
}

/// `Enum.__str__`, or that of the data type.
pub fn text(value: &Value) -> Option<String> {
    let (inst, info) = member(value)?;
    if info.shows_plain {
        return Some(plain(value)?.str_string());
    }
    let class = &inst.class.name;
    Some(own_name(value).map_or_else(
        || format!("{class}({})", own_value(value).unwrap_or(Value::None).repr_string()),
        |name| format!("{class}.{name}"),
    ))
}

/// What `format` works on in place of a member.
pub fn formatted(interp: &mut Interp, value: &Value) -> R<Option<Value>> {
    match member(value) {
        Some((_, info)) if info.shows_plain => Ok(plain(value)),
        Some(_) => through_library(interp.str_value(value)).map(|text| Some(Value::string(text))),
        None => Ok(plain(value)),
    }
}

// ------------------------------------------------------------------ the module's classes

/// The class of the module `enum` with this name.
pub fn base(name: &str) -> Rc<ClassObj> {
    let known = BASES.with_borrow(|bases| bases.iter().find(|class| *class.name == *name).cloned());
    if let Some(class) = known {
        return class;
    }
    let mut dict = AttrMap::default();
    let (parents, mixin, flag): (&[&str], _, _) = match name {
        "ReprEnum" => (&["Enum"], None, None),
        "IntEnum" => (&["ReprEnum", "Enum"], Some(TypeKind::Int), None),
        "StrEnum" => (&["ReprEnum", "Enum"], Some(TypeKind::Str), None),
        "Flag" => (&["Enum"], None, Some(Boundary::Strict)),
        "IntFlag" => (&["ReprEnum", "Flag", "Enum"], Some(TypeKind::Int), Some(Boundary::Keep)),
        _ => {
            for (name, attribute) in [("name", "_name_"), ("value", "_value_")] {
                dict.insert(&intern(name), Value::Obj(Rc::new(Obj::EnumField(intern(attribute)))));
            }
            let missing = Obj::ClassMethod(Value::Builtin(&"enum._missing_"));
            dict.insert(&intern("_missing_"), Value::Obj(Rc::new(missing)));
            (&[], None, None)
        }
    };
    let mro = parents.iter().map(|name| base(name)).collect();
    let layout = Layout::Enum(Rc::new(Enumeration::new(mixin, mixin.is_some(), flag)));
    let name = intern(name);
    let class = Rc::new(ClassObj::new(name.clone(), "enum", Some(name), mro, dict, layout));
    BASES.with_borrow_mut(|bases| bases.push(class.clone()));
    class
}

/// The functions of the module, and the methods that `super()` gets to.
pub fn function(interp: &mut Interp, name: &str, args: &[Value], kw: &Kw) -> R<Value> {
    no_kw(kw, name)?;
    match (name, args) {
        // Stands for the next value until the body of the class assigns it.
        ("auto", []) => Ok(Value::Builtin(&"enum.auto()")),
        ("unique", [value @ Value::Class(class)]) if let Some(info) = of(class) => {
            let members = info.members.borrow();
            let aliases: Vec<String> = members
                .map
                .iter()
                .filter_map(|(key, member)| {
                    let (Value::Str(alias), Some(name)) = (&key.0, own_name(member)) else { return None };
                    (*alias != name).then(|| format!("{alias} -> {name}"))
                })
                .collect();
            if aliases.is_empty() {
                return Ok(value.clone());
            }
            let message = format!("duplicate values found in {}: {}", class_repr(class, info), aliases.join(", "));
            Err(Interp::exc(ExcKind::ValueError, message))
        }
        ("_missing_", [Value::Class(class), value]) if let Some(info) = of(class) => {
            if info.is_flag() {
                composite(interp, class, info, value)
            } else {
                Ok(Value::None)
            }
        }
        _ => unsupported(format!("enum.{name} with these arguments")),
    }
}

// ------------------------------------------------------------------ definition

/// The body of a class while it runs, as `EnumDict` keeps it.
struct Body {
    members: Vec<(Text, Value)>,
    /// The values `auto()` goes by.
    last: Vec<Value>,
    next: Next,
    /// A `_generate_next_value_` of the program.
    generate: Option<Value>,
    start: i64,
    automatic: bool,
}

/// Puts the names a target binds into `names`, or fails for one that binds something else.
fn bound_names(target: &Expr, names: &mut Vec<Text>) -> R<()> {
    match target {
        Expr::Name(name) => names.push(name.id.clone()),
        Expr::Tuple(items) | Expr::List(items) => return items.iter().try_for_each(|item| bound_names(item, names)),
        _ => return unsupported("this assignment in an enum"),
    }
    Ok(())
}

/// Whether `value` is a descriptor, which is no member.
fn is_descriptor(value: &Value) -> bool {
    match value {
        Value::Func(_) => true,
        Value::Obj(obj) => {
            matches!(
                &**obj,
                Obj::StaticMethod(_)
                    | Obj::ClassMethod(_)
                    | Obj::Property(..)
                    | Obj::Cached(..)
                    | Obj::CachedProperty(_)
            )
        }
        _ => false,
    }
}

fn is_auto(value: &Value) -> bool {
    matches!(*value, Value::Builtin(&"enum.auto()"))
}

impl Body {
    fn new(class: &Rc<ClassObj>, info: &Enumeration) -> Self {
        let next = if info.is_flag() {
            Next::Bit
        } else if class.is_subclass(&base("StrEnum")) {
            Next::Lower
        } else {
            Next::Increment
        };
        let generate = class.lookup("_generate_next_value_").map(function_of);
        Self { members: Vec::new(), last: Vec::new(), next, generate, start: 1, automatic: false }
    }

    /// The value of the next member where it is automatic.
    fn next_value(&self, interp: &mut Interp, name: &Text) -> R<Value> {
        let count = i64::try_from(self.members.len()).unwrap_or(i64::MAX);
        if let Some(generate) = &self.generate {
            let args = vec![
                Value::Str(name.clone()),
                Value::Int(self.start),
                Value::Int(count),
                Value::list(self.last.clone()),
            ];
            return through_library(interp.call(generate.clone(), args, Vec::new()));
        }
        let integers = self.last.iter().map(|value| if let Value::Int(n) = value { Some(*n) } else { None });
        let largest = integers.collect::<Option<Vec<_>>>().map(|values| values.into_iter().max());
        let next = match (self.next, largest) {
            (Next::Lower, _) if name.is_ascii() => return Ok(Value::string(name.to_ascii_lowercase())),
            (Next::Increment | Next::Bit, Some(None)) => Some(self.start),
            (Next::Increment, Some(Some(last))) => last.checked_add(1),
            (Next::Bit, Some(Some(last @ 0..))) => 1i64.checked_shl(bit_length(last)).filter(|next| *next > 0),
            _ => None,
        };
        next.map(Value::Int).ok_or_else(|| Ex::Unsupported("auto() after these values".into()))
    }

    /// What `name` is bound to once `value` was assigned to it.
    fn assign(&mut self, interp: &mut Interp, class: &str, name: &Text, value: Value) -> R<Value> {
        let defined = self.members.iter().find(|(known, _)| known == name);
        if let Some((_, old)) = defined {
            let message = format!("'{name}' already defined as {}", interp.repr(old)?);
            return through_library(Err(Interp::exact(ExcKind::TypeError, message)));
        }
        let private =
            name.strip_prefix('_').and_then(|rest| rest.strip_prefix(class)).is_some_and(|rest| rest.starts_with("__"));
        if is_special(name) || private && !name.ends_with("__") {
            return Ok(value);
        }
        if name.starts_with("__") || name.starts_with('_') && name.ends_with('_') || name.is_empty() {
            return unsupported(format!("{name} in an enum"));
        }
        if is_descriptor(&value) {
            return Ok(value);
        }
        if matches!(&**name, "mro" | "name" | "value") {
            return unsupported(format!("an enum member named {name}"));
        }
        let value = match &value {
            Value::Builtin(_) if !is_auto(&value) => return unsupported("a function as an enum value"),
            Value::Obj(obj) if !obj.hashable() => return unsupported("an object as an enum value"),
            Value::Iter(_) | Value::Method(_) | Value::Bound(_) | Value::Module(_) | Value::Exc(_) => {
                return unsupported("this value in an enum");
            }
            Value::Tuple(items) if items.iter().any(is_auto) => {
                let mut values = Vec::with_capacity(items.len());
                for item in items.iter() {
                    values.push(if is_auto(item) { self.automatic(interp, name)? } else { item.clone() });
                }
                Value::tuple(values)
            }
            _ if is_auto(&value) => self.automatic(interp, name)?,
            _ => {
                self.last.push(value.clone());
                value
            }
        };
        self.members.push((name.clone(), value.clone()));
        Ok(value)
    }

    fn automatic(&mut self, interp: &mut Interp, name: &Text) -> R<Value> {
        let value = self.next_value(interp, name)?;
        self.automatic = true;
        self.last.push(value.clone());
        Ok(value)
    }

    /// Checks what a `def` or `class` statement bound.
    fn method(&mut self, name: &Text, value: &Value) -> R<()> {
        let nested = matches!(value, Value::Class(_));
        if !is_descriptor(value) && !nested || self.members.iter().any(|(known, _)| known == name) {
            return unsupported(format!("{name} in an enum"));
        }
        if !is_special(name) && name.starts_with('_') && name.ends_with('_') {
            match (&**name, value) {
                ("_generate_next_value_", _) if !self.automatic => self.generate = Some(function_of(value.clone())),
                ("_missing_", Value::Obj(obj)) if matches!(**obj, Obj::ClassMethod(_)) => {}
                _ => return unsupported(format!("{name} in an enum")),
            }
        }
        Ok(())
    }

    /// Runs the body of `def` one statement at a time.
    fn run(&mut self, interp: &mut Interp, def: &ClassDef, frame: &mut Frame) -> R<()> {
        for statement in &def.body {
            if !matches!(interp.block(std::slice::from_ref(statement), frame)?, Flow::Normal) {
                return unsupported("control flow out of a class body");
            }
            let mut names = Vec::new();
            let method = matches!(statement.kind, StmtKind::Def(..) | StmtKind::Class(..));
            bindings(statement, &mut names)?;
            for name in names {
                let place = def.slot_names.borrow().iter().position(|known| *known == name);
                let Some(slot) = place.and_then(|place| frame.slots.get_mut(place)) else {
                    return unsupported("this name in an enum");
                };
                let value = if let Value::Cell(cell) = slot { cell.borrow().clone() } else { slot.clone() };
                if method {
                    self.method(&name, &value)?;
                    continue;
                }
                let value = self.assign(interp, &def.name, &name, value)?;
                if let Value::Cell(cell) = slot {
                    *cell.borrow_mut() = value;
                } else {
                    *slot = value;
                }
            }
        }
        Ok(())
    }
}

/// The names that a statement in the body of an enumeration binds.
fn bindings(statement: &Stmt, names: &mut Vec<Text>) -> R<()> {
    match &statement.kind {
        StmtKind::Assign(targets, _) => targets.iter().try_for_each(|target| bound_names(target, names)),
        StmtKind::AnnAssign(target, value, _) => value.as_ref().map_or(Ok(()), |_| bound_names(target, names)),
        StmtKind::Def(name, ..) | StmtKind::Class(name, _) => {
            names.push(name.id.clone());
            Ok(())
        }
        StmtKind::Expr(_) | StmtKind::Pass => Ok(()),
        _ => unsupported("this statement in an enum"),
    }
}

/// The function in a static method.
fn function_of(value: Value) -> Value {
    match &value {
        Value::Obj(obj) if let Obj::StaticMethod(function) = &**obj => function.clone(),
        _ => value,
    }
}

const fn bit_length(value: i64) -> u32 {
    64u32.saturating_sub(value.unsigned_abs().leading_zeros())
}

const fn single_bit(value: i64) -> bool {
    value != 0 && value & value.wrapping_sub(1) == 0
}

/// What the bases of a new enumeration make it: its user classes, the last of which is the
/// enumeration it extends, and its data type.
fn parents(name: &str, bases: Vec<Value>) -> R<(Vec<Rc<ClassObj>>, Enumeration)> {
    let mut classes: Vec<Rc<ClassObj>> = Vec::new();
    let mut mixin = None;
    for base in bases {
        match base {
            Value::Class(class) => {
                if class.exc_base.is_some()
                    || class.dataclass_info().is_some()
                    || matches!(class.layout, Layout::Tuple(_))
                    || class.lookup("__repr__").is_some() && matches!(class.layout, Layout::Object)
                {
                    return unsupported("these bases with an enum");
                }
                classes.push(class);
            }
            Value::Type(kind @ (TypeKind::Int | TypeKind::Str | TypeKind::Float)) if mixin.is_none() => {
                mixin = Some(kind);
            }
            other => return unsupported(format!("{} as a base of an enum", other.repr_string())),
        }
    }
    let extended: Vec<_> = classes.iter().filter_map(|class| of(class)).collect();
    let (Some(parent), [info]) = (classes.last(), extended.as_slice()) else {
        return unsupported("several enums as bases");
    };
    if !info.members.borrow().map.is_empty() {
        let message = format!("<enum {}> cannot extend {}", Value::str(name).repr_string(), class_repr(parent, info));
        return through_library(Err(Interp::exact(ExcKind::TypeError, message)));
    }
    let direct = Rc::ptr_eq(parent, &base("ReprEnum"));
    if mixin.is_some() && info.mixin.is_some() || direct && mixin.is_none() {
        return unsupported("the data type of this enum");
    }
    let info = Enumeration::new(mixin.or(info.mixin), info.shows_plain || direct, info.flag);
    Ok((classes, info))
}

/// Fails for a class whose methods change what a member is as a number or string.
fn check_methods(class: &ClassObj, info: &Enumeration) -> R<()> {
    let known = ["__init__", "__str__", "__repr__", "__doc__", "__call__"];
    for class in std::iter::once(class).chain(class.mro.iter().map(Rc::as_ref)) {
        for name in class.dict.borrow().keys().filter(|name| is_special(name)) {
            let changed = (info.mixin.is_some() || info.is_flag()) && !known.contains(&&**name);
            if changed || info.shows_plain && &**name == "__str__" || matches!(&**name, "__getattr__" | "__order__") {
                return unsupported(format!("{name} in an enum"));
            }
        }
    }
    Ok(())
}

/// Makes the class of a `class` statement with these bases, of which the last is an enumeration.
pub fn define(interp: &mut Interp, def: &Rc<ClassDef>, f: &Frame, bases: Vec<Value>) -> R<Value> {
    let (parents, info) = parents(&def.name, bases)?;
    let Some(parent) = parents.last() else { return unsupported("an enum without bases") };
    let mut body = Body::new(parent, &info);
    let mut frame = Interp::new_frame(&def.scope, Interp::capture(&def.scope, f));
    interp.stack.push((super::attrs::label(&def.name), 0));
    let result = body.run(interp, def, &mut frame);
    interp.stack.pop();
    result?;
    let mut dict = super::classes::class_attributes(def, &frame);
    for (name, _) in &body.members {
        dict.remove(name);
    }
    super::classes::check_unmodeled(&dict, false)?;
    let qualname = (!def.nested.get()).then(|| def.name.clone());
    let module = interp.module_name(interp.line());
    make(interp, (&def.name, module, qualname), &parents, info, dict, body.members)
}

/// Makes the class and its members.
fn make(
    interp: &mut Interp,
    (name, module, qualname): (&Text, &'static str, Option<Text>),
    parents: &[Rc<ClassObj>],
    info: Enumeration,
    dict: AttrMap,
    members: Vec<(Text, Value)>,
) -> R<Value> {
    let Some(mro) = super::classes::resolution_order(parents) else {
        return unsupported("the method resolution order of an enum");
    };
    if info.mixin.is_some() {
        MIXED.with(|mixed| mixed.set(true));
        // Programs have no use for those of Pillow other than to hand them back.
        if !module.starts_with("PIL.") {
            DOUBTFUL.with(|doubtful| doubtful.set(true));
        }
    }
    let layout = Layout::Enum(Rc::new(info));
    let class = Rc::new(ClassObj::new(name.clone(), module, qualname, mro, dict, layout));
    super::classes::own_methods(&class);
    let Some(info) = of(&class) else { return unsupported("an enum") };
    check_methods(&class, info)?;
    for (name, value) in members {
        if class.lookup(&name).is_some() || info.mixin.is_some() && DATA_ATTRS.contains(&&*name) {
            return unsupported(format!("an enum member that hides the attribute {name}"));
        }
        add_member(interp, &class, info, &name, value)?;
    }
    Ok(Value::Class(class))
}

/// An `IntEnum` of the library, whose members count from 1.
pub fn numbers(name: &str, module: &'static str, members: &[&str]) -> Value {
    MIXED.with(|mixed| mixed.set(true));
    DOUBTFUL.with(|doubtful| doubtful.set(true));
    let info = Rc::new(Enumeration::new(Some(TypeKind::Int), true, None));
    let mro = ["IntEnum", "ReprEnum", "Enum"].map(base).to_vec();
    let name = intern(name);
    let layout = Layout::Enum(info.clone());
    let class = Rc::new(ClassObj::new(name.clone(), module, Some(name), mro, AttrMap::default(), layout));
    for (name, number) in members.iter().zip(1..) {
        let (name, number) = (intern(name), Value::Int(number));
        let member = Value::Instance(blank_member(&class, &name, &number, Some(number.clone())));
        class.set(&name, member.clone());
        info.names.borrow_mut().push(name.clone());
        info.members.borrow_mut().map.insert(Key(Value::Str(name)), member.clone());
        info.record(number, member);
    }
    Value::Class(class)
}

/// The plain value a new member of a class with a data type has.
fn convert(interp: &mut Interp, class: &Rc<ClassObj>, kind: TypeKind, value: &Value) -> R<Value> {
    if matches!(value, Value::Tuple(_)) {
        return unsupported("a tuple as the value of an enum with a data type");
    }
    if class.is_subclass(&base("StrEnum")) && !matches!(resolved(value).as_ref(), Value::Str(_)) {
        let message = format!("{} is not a string", interp.repr(value)?);
        return Err(Interp::exact(ExcKind::TypeError, message));
    }
    super::builtins::construct(interp, kind, vec![value.clone()], Vec::new())
}

/// `_proto_member.__set_name__`.
fn add_member(interp: &mut Interp, class: &Rc<ClassObj>, info: &Enumeration, name: &Text, value: Value) -> R<()> {
    let args = if let Value::Tuple(items) = &value { items.to_vec() } else { vec![value.clone()] };
    let plain = info.mixin.map(|kind| through_library(convert(interp, class, kind, &value))).transpose()?;
    let value = plain.clone().unwrap_or(value);
    let inst = blank_member(class, name, &value, plain);
    let mut member = Value::Instance(inst.clone());
    if let Some(init) = class.lookup("__init__") {
        through_library(super::classes::run_init(interp, init, &member, args, Vec::new()))?;
        // It may set `_value_`, but the member is found by the value it was made of.
    }
    let order = i64::try_from(info.names.borrow().len()).unwrap_or(i64::MAX);
    inst.dict.borrow_mut().insert(&intern("_sort_order_"), Value::Int(order));
    if info.is_flag() {
        let Value::Int(bits @ 0..) = value else { return unsupported("a flag with this value") };
        info.mask.set(info.mask.get() | bits);
        if single_bit(bits) {
            info.singles.set(info.singles.get() | bits);
        }
    }
    match info.find(&value)? {
        Some(known) => member = known,
        None if info.is_flag() && !single_bit(bits(&member)) => {}
        None => info.names.borrow_mut().push(name.clone()),
    }
    class.set(name, member.clone());
    info.members.borrow_mut().map.insert(Key(Value::Str(name.clone())), member.clone());
    if is_hashable(&value) {
        info.record(value, member);
    }
    Ok(())
}

/// A member that the class does not know yet.
fn blank_member(class: &Rc<ClassObj>, name: &Text, value: &Value, plain: Option<Value>) -> Rc<Instance> {
    let inst = super::classes::blank_instance(class);
    let own = [
        (PLAIN, plain),
        ("_value_", Some(value.clone())),
        ("_name_", Some(Value::Str(name.clone()))),
        ("__objclass__", Some(Value::Class(class.clone()))),
    ];
    for (name, value) in own {
        if let Some(value) = value {
            inst.dict.borrow_mut().insert(&intern(name), value);
        }
    }
    inst
}

// ------------------------------------------------------------------ the class as a container

/// `Class(value)`, or a new class from one without members.
pub fn instantiate(
    interp: &mut Interp,
    class: &Rc<ClassObj>,
    info: &Enumeration,
    mut args: Vec<Value>,
    kw: Kw,
) -> R<Value> {
    if info.members.borrow().map.is_empty() {
        return functional(interp, class, args, kw);
    }
    no_kw(&kw, "enum")?;
    let value = match args.len() {
        0 => return unsupported("an enum called without a value"),
        1 => args.pop().unwrap_or(Value::None),
        _ => Value::tuple(args),
    };
    through_library(lookup(interp, class, info, value))
}

/// `Enum.__new__`.
fn lookup(interp: &mut Interp, class: &Rc<ClassObj>, info: &Enumeration, value: Value) -> R<Value> {
    let ours = |value: &Value| matches!(value, Value::Instance(inst) if Rc::ptr_eq(&inst.class, class));
    if ours(&value) {
        return Ok(value);
    }
    if let Some(member) = info.find(&value)? {
        return Ok(member);
    }
    let missing = class.lookup("_missing_").and_then(|missing| match &missing {
        Value::Obj(obj) if let Obj::ClassMethod(function @ Value::Func(_)) = &**obj => Some(function.clone()),
        _ => None,
    });
    let found = match missing {
        Some(missing) => interp.call(missing, vec![Value::Class(class.clone()), value.clone()], Vec::new())?,
        None if info.is_flag() => composite(interp, class, info, &value)?,
        None => Value::None,
    };
    match found {
        Value::None => Err(invalid(interp, class, &value)),
        found if ours(&found) => Ok(found),
        _ => unsupported("a _missing_ that returns no member"),
    }
}

fn invalid(interp: &mut Interp, class: &ClassObj, value: &Value) -> Ex {
    let Some(qualname) = &class.qualname else { return Ex::Unsupported("the qualified name of a nested enum".into()) };
    match interp.repr(value) {
        Ok(shown) => Interp::exc(ExcKind::ValueError, format!("{shown} is not a valid {qualname}")),
        Err(error) => error,
    }
}

/// The module's own `bin`, in two's complement with the sign apart.
fn binary(value: i64, width: u32) -> String {
    let digit = |bit: u32| if value.checked_shr(bit).unwrap_or(0) & 1 == 0 { '0' } else { '1' };
    let digits: String = (0..width).rev().map(digit).collect();
    format!("0b{} {digits}", u8::from(value < 0))
}

/// `Flag._missing_`: the member that stands for several at once.
fn composite(interp: &mut Interp, class: &Rc<ClassObj>, info: &Enumeration, wanted: &Value) -> R<Value> {
    const LARGEST: i64 = 1 << 61;
    let Some(number) = int_like(&resolved(wanted)) else {
        return if matches!(wanted, Value::BigInt(_)) {
            unsupported("a flag beyond 64 bits")
        } else {
            Err(invalid(interp, class, wanted))
        };
    };
    let (mask, singles, strict) = (info.mask.get(), info.singles.get(), info.flag == Some(Boundary::Strict));
    if mask >= LARGEST || !(-LARGEST..LARGEST).contains(&number) {
        return unsupported("a flag beyond 64 bits");
    }
    let power = |bits: u32| 1i64.checked_shl(bits).unwrap_or(0);
    let all = power(bit_length(mask)).wrapping_sub(1);
    let mut value = number;
    if !(!all..=all).contains(&value) || value & (all ^ mask) != 0 {
        if strict {
            let width = bit_length(value).max(bit_length(mask));
            let message = format!(
                "{} invalid value {}\n    given {}\n  allowed {}",
                class_repr(class, info),
                interp.repr(wanted)?,
                binary(value, width),
                binary(mask, width)
            );
            return Err(Interp::exc(ExcKind::ValueError, message));
        }
        if value < 0 {
            value = value.wrapping_add(all.wrapping_add(1).max(power(bit_length(value))));
        }
    }
    let negative = value < 0;
    if negative {
        value = if strict { singles & value } else { value.wrapping_add(all.wrapping_add(1)) };
    }
    if strict && value & !mask != 0 {
        return unsupported("a flag with unknown bits");
    }
    let mut members = listed_bits(info, value & singles);
    if value & !singles != 0 {
        for member in info.members.borrow().map.values() {
            let part = bits(member);
            if part != 0 && part & value == part && !members.iter().any(|known| known.is(member)) {
                members.push(member.clone());
            }
        }
    }
    let combined = members.iter().fold(0, |known, member| known | bits(member));
    let unknown = value ^ combined;
    let mut name = members.iter().filter_map(own_name).map(|name| name.to_string()).collect::<Vec<_>>().join("|");
    if combined != 0 && unknown != 0 {
        if strict {
            let message = format!("{}: no members with value {unknown}", class_repr(class, info));
            return Err(Interp::exc(ExcKind::ValueError, message));
        }
        name = format!("{name}|{unknown}");
    }
    let inst = super::classes::blank_instance(class);
    {
        let mut dict = inst.dict.borrow_mut();
        if info.mixin.is_some() {
            dict.insert(&intern(PLAIN), Value::Int(value));
        }
        dict.insert(&intern("_value_"), Value::Int(value));
        dict.insert(&intern("_name_"), if combined == 0 { Value::None } else { Value::string(name) });
    }
    let member = info.record(Value::Int(value), Value::Instance(inst));
    if negative {
        info.record(Value::Int(number), member.clone());
    }
    Ok(member)
}

/// The members for single bits in `value`: by value, or in the order of their definition if that
/// is another one.
fn listed_bits(info: &Enumeration, value: i64) -> Vec<Value> {
    let mut members = info.listed();
    members.retain(|member| bits(member) & value != 0);
    members
}

/// `value in Class`.
pub fn holds(interp: &mut Interp, class: &Rc<ClassObj>, info: &Enumeration, value: &Value) -> R<bool> {
    if matches!(value, Value::Instance(inst) if inst.class.is_subclass(class)) {
        return Ok(true);
    }
    if info.is_flag() {
        if !matches!(class.lookup("_missing_"), Some(Value::Obj(obj)) if matches!(&*obj, Obj::ClassMethod(Value::Builtin(_))))
        {
            return unsupported("membership in a flag with its own _missing_");
        }
        match composite(interp, class, info, value) {
            Err(Ex::Py(error)) if error.kind == ExcKind::ValueError => {}
            result => return result.map(|_| true),
        }
    }
    Ok(info.find(value)?.is_some())
}

/// `Class[name]`.
pub fn named(interp: &mut Interp, info: &Enumeration, name: &Value) -> R<Value> {
    let member = {
        let key = interp.key_ref(name, "dict key")?;
        info.members.borrow().map.get(&key).cloned()
    };
    through_library(member.ok_or_else(|| Interp::key_error(name.clone())))
}

pub fn iter(members: Vec<Value>) -> Value {
    Interp::make_iter(Iter::Values(members.into_iter(), "generator"))
}

/// Attributes of the class beside its members and methods.
pub fn class_attr(class: &ClassObj, name: &str) -> Option<Value> {
    let info = of(class)?;
    Some(match name {
        super::attrs::MEMBERS_SNAPSHOT | "_member_map_" => Value::Dict(info.members.clone()),
        "_value2member_map_" => Value::Dict(info.values.clone()),
        "_member_names_" => Value::list(info.names.borrow().iter().cloned().map(Value::Str).collect()),
        _ => return None,
    })
}

/// The error for an attribute that only members have.
pub fn no_attribute(class: &ClassObj, name: &str) -> Ex {
    let shown = of(class).map_or_else(String::new, |info| class_repr(class, info));
    let error = Interp::exc(ExcKind::AttributeError, format!("{shown} has no attribute '{name}'"));
    through_library::<()>(Err(error)).err().unwrap_or_else(|| Ex::Unsupported(name.into()))
}

/// Fails for an attribute of the class that is a member.
pub fn check_assignment(class: &ClassObj, name: &str) -> R<()> {
    let Some(info) = of(class) else { return Ok(()) };
    if class.module == "enum" || name.starts_with('_') {
        return unsupported("changing an enum");
    }
    if info.members.borrow().map.contains_key(&KeyRef(&Value::str(name))) {
        let message = format!("cannot reassign member '{name}'");
        return through_library(Err(Interp::exc(ExcKind::AttributeError, message)));
    }
    Ok(())
}

// ------------------------------------------------------------------ operators

/// The bits that `other` has for an operator of `flag`, if it takes it.
fn operand(flag: &Rc<Instance>, info: &Enumeration, other: &Value) -> R<Option<i64>> {
    match member(other) {
        Some((inst, _)) if inst.class.is_subclass(&flag.class) => Ok(Some(bits(other))),
        Some((_, theirs)) if info.mixin.is_some() && theirs.mixin.is_some() => {
            unsupported("flags of different classes")
        }
        Some(_) => Ok(None),
        None if info.mixin.is_some() && matches!(other, Value::BigInt(_)) => unsupported("a flag beyond 64 bits"),
        None => Ok(int_like(other).filter(|_| info.mixin.is_some())),
    }
}

/// `a op b` where one is a member and has an answer of its own.
pub fn binop(interp: &mut Interp, op: BinOp, a: &Value, b: &Value) -> R<Option<Value>> {
    if matches!(op, BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor) {
        for (flag, other) in [(a, b), (b, a)] {
            if let Some((inst, info)) = member(flag)
                && info.is_flag()
                && let Some(theirs) = operand(inst, info, other)?
            {
                let ours = bits(flag);
                let value = match op {
                    BinOp::BitAnd => ours & theirs,
                    BinOp::BitOr => ours | theirs,
                    _ => ours ^ theirs,
                };
                let class = inst.class.clone();
                return through_library(lookup(interp, &class, info, Value::Int(value))).map(Some);
            }
        }
    }
    match plain_pair(a, b) {
        Some((a, b)) => unwrapped(interp.binop(op, a, b)).map(Some),
        None => Ok(None),
    }
}

/// `~flag`.
pub fn inverted(interp: &mut Interp, value: &Value) -> R<Option<Value>> {
    let Some((inst, info)) = member(value).filter(|(_, info)| info.is_flag()) else { return Ok(None) };
    let rest = !bits(value);
    let rest = if info.flag == Some(Boundary::Keep) { rest } else { info.singles.get() & rest };
    through_library(lookup(interp, &inst.class, info, Value::Int(rest))).map(Some)
}

/// The members in a flag.
pub fn flags_in(value: &Value) -> Option<Vec<Value>> {
    let (_, info) = member(value).filter(|(_, info)| info.is_flag())?;
    Some(listed_bits(info, bits(value) & info.mask.get()))
}

/// `len(flag)`, which counts its bits.
pub fn flag_len(value: &Value) -> Option<usize> {
    member(value).filter(|(_, info)| info.is_flag())?;
    usize::try_from(bits(value).count_ones()).ok()
}

/// `item in flag`.
pub fn flag_holds(flag: &Value, item: &Value) -> Option<R<bool>> {
    let (inst, _) = member(flag).filter(|(_, info)| info.is_flag())?;
    if !matches!(item, Value::Instance(item) if item.class.is_subclass(&inst.class)) {
        return Some(unsupported("looking for another value in a flag"));
    }
    Some(Ok(bits(item) & bits(flag) == bits(item)))
}

/// Whether a member is true, where its class has no method for that.
pub fn truth(value: &Value) -> Option<bool> {
    let (_, info) = member(value)?;
    if info.is_flag() { Some(bits(value) != 0) } else { plain(value).map(|plain| plain.truthy()) }
}

// ------------------------------------------------------------------ the functional API

/// `Enum('Name', 'A B C')` and its other forms.
fn functional(interp: &mut Interp, class: &Rc<ClassObj>, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let mut args = args.into_iter();
    let (name, names) = (args.next(), args.next().or_else(|| take_kw(&mut kw, "names")));
    let (Some(Value::Str(name)), Some(names), None) = (name, names, args.next()) else {
        return unsupported("making an enum with these arguments");
    };
    let mut bases = vec![Value::Class(class.clone())];
    match take_kw(&mut kw, "type") {
        Some(Value::None) | None => {}
        Some(kind) => bases.insert(0, kind),
    }
    let start = match take_kw(&mut kw, "start") {
        None => 1,
        Some(Value::Int(start)) => start,
        Some(_) => return unsupported("the start of an enum"),
    };
    let module = match take_kw(&mut kw, "module") {
        None | Some(Value::None) => interp.module_name(interp.line()),
        Some(Value::Str(module)) => super::attrs::label(&module),
        Some(_) => return unsupported("the module of an enum"),
    };
    no_kw(&kw, "enum")?;
    let (parents, info) = parents(&name, bases)?;
    let mut body = Body::new(class, &info);
    body.start = start;
    let names = match &names {
        Value::Str(names) => {
            let names = names.split(|c| c == ',' || py_isspace(c)).filter(|name| !name.is_empty());
            names.map(|name| Value::Str(intern(name))).collect()
        }
        Value::Dict(dict) => {
            dict.borrow().map.iter().map(|(name, value)| Value::pair(name.0.clone(), value.clone())).collect()
        }
        Value::List(_) | Value::Tuple(_) => interp.collect_values(&names)?,
        _ => return unsupported("the names of an enum"),
    };
    for item in names {
        let (name, value) = match &item {
            Value::Str(member) => (intern(member), None),
            Value::Tuple(pair) if let [Value::Str(member), value] = &**pair => (intern(member), Some(value.clone())),
            _ => return unsupported("the names of an enum"),
        };
        if value.as_ref().is_some_and(|value| is_auto(value) || is_descriptor(value)) || is_special(&name) {
            return unsupported("an enum member like this");
        }
        let value = value.map_or_else(|| body.next_value(interp, &name), Ok)?;
        body.assign(interp, "", &name, value)?;
    }
    through_library(make(interp, (&name, module, Some(name.clone())), &parents, info, AttrMap::default(), body.members))
}
