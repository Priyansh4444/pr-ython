//! `ast`: trees of sources.
//!
//! A node is an `Instance` of a class of the module, with its fields and its place as attributes,
//! so that programs can read and change it like any other object.

use super::attrs::{AttrMap, intern};
use super::builtins::{Kw, no_kw, take_kw};
use super::extension::{Extension, wrap};
use super::grammar::node::{CLASSES, Class, Item, Kind};
use super::grammar::{self, Failure, Origin, Trouble};
use super::interp::{Ex, Interp, R, unsupported};
use super::named::Layout;
use super::objects::Obj;
use super::shared::Text;
use super::value::{ClassObj, ExcKind, ExcObj, Instance, Key, KeySet, Map, Value, is_hashable};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

const PLACE: [&str; 4] = ["lineno", "col_offset", "end_lineno", "end_col_offset"];

/// The attributes of nodes that are no builtin's.
#[rustfmt::skip]
pub const ATTRS: &[&str] = &[
    "_attributes", "_fields", "annotation", "arg", "asname", "attr", "bases", "body", "bound", "cases", "cause",
    "cls", "col_offset", "comparators", "context_expr", "conversion", "ctx", "decorator_list", "default_value",
    "defaults", "elt", "elts", "end_col_offset", "end_lineno", "end_offset", "exc", "finalbody", "format_spec", "func",
    "generators", "guard", "handlers", "id", "ifs", "is_async", "is_lazy", "iter", "keywords", "kind", "kw_defaults",
    "kwarg", "kwd_attrs", "kwd_patterns", "kwonlyargs", "left", "level", "lineno", "module", "msg", "names", "offset", "op",
    "operand", "ops", "optional_vars", "orelse", "patterns", "posonlyargs", "rest", "returns", "right", "simple",
    "slice", "step", "subject", "tag", "target", "targets", "test", "text", "type", "type_comment", "type_ignores",
    "type_params", "vararg",
];

/// A field of a node, with what it is without a value.
struct Field {
    name: Text,
    default: Default,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Default {
    Required,
    Nothing,
    Empty,
}

/// What is needed to make nodes of a class.
struct Shape {
    class: Rc<ClassObj>,
    fields: Vec<Field>,
    placed: bool,
}

thread_local! {
    static KNOWN: RefCell<HashMap<&'static str, Rc<ClassObj>>> = RefCell::default();
    static SHAPES: RefCell<HashMap<Kind, Rc<Shape>>> = RefCell::default();
    /// The one node of a class without fields that all trees share.
    static SHARED: RefCell<HashMap<Kind, Value>> = RefCell::default();
}

fn fields_of(class: &'static Class) -> impl Iterator<Item = (&'static str, Default)> {
    class.fields.split_ascii_whitespace().map(|field| match (field.strip_suffix('*'), field.strip_suffix('?')) {
        (Some(name), _) => (name, Default::Empty),
        (_, Some(name)) => (name, Default::Nothing),
        _ => (field, Default::Required),
    })
}

/// Whether nodes of the class know where they are.
fn is_placed(name: &str, base: &str) -> bool {
    matches!(base, "stmt" | "expr" | "excepthandler" | "pattern" | "type_param")
        || matches!(name, "arg" | "keyword" | "alias")
}

/// The class of the module with this name.
pub fn class(name: &str) -> Option<Rc<ClassObj>> {
    if let Some(class) = KNOWN.with_borrow(|known| known.get(name).cloned()) {
        return Some(class);
    }
    let own = CLASSES.iter().find(|class| class.name == name);
    let own_name = match own {
        Some(class) => class.name,
        None if name == "AST" => "AST",
        None => CLASSES.iter().find(|class| class.base == name)?.base,
    };
    let base = own.map_or("AST", |class| class.base);
    let mut mro = Vec::new();
    if base != "AST" {
        mro.push(class(base)?);
    }
    if name != "AST" {
        mro.push(class("AST")?);
    }
    let mut dict = AttrMap::default();
    let names = |names: &[&str]| Value::tuple(names.iter().map(|name| Value::Str(intern(name))).collect());
    let fields: Vec<&str> = own.into_iter().flat_map(fields_of).map(|(name, _)| name).collect();
    for name in ["_fields", "__match_args__"] {
        dict.insert(&intern(name), names(&fields));
    }
    let placed = is_placed(name, base) || is_placed("", name);
    dict.insert(&intern("_attributes"), names(if placed { &PLACE } else { &[] }));
    if placed && !matches!(base, "pattern" | "type_param") && !matches!(name, "pattern" | "type_param") {
        for name in ["end_lineno", "end_col_offset"] {
            dict.insert(&intern(name), Value::None);
        }
    }
    for (name, _) in own.into_iter().flat_map(fields_of).filter(|(_, default)| *default == Default::Nothing) {
        dict.insert(&intern(name), Value::None);
    }
    let text = intern(own_name);
    let made = Rc::new(ClassObj::new(text.clone(), "ast", Some(text), mro, dict, Layout::Node(own)));
    KNOWN.with_borrow_mut(|known| known.insert(own_name, made.clone()));
    Some(made)
}

/// A class for a program that names it.
pub fn member(name: &str) -> R<Value> {
    class(name).map_or_else(|| unsupported(format!("ast.{name}")), |class| Ok(Value::Class(class)))
}

fn shape(kind: Kind) -> R<Rc<Shape>> {
    if let Some(shape) = SHAPES.with_borrow(|shapes| shapes.get(&kind).cloned()) {
        return Ok(shape);
    }
    let known = CLASSES.iter().find(|class| class.kind == kind).and_then(|own| Some((own, class(own.name)?)));
    let Some((own, class)) = known else { return unsupported("a class of nodes") };
    let fields = fields_of(own).map(|(name, default)| Field { name: intern(name), default }).collect();
    let shape = Rc::new(Shape { class, fields, placed: is_placed(own.name, own.base) });
    SHAPES.with_borrow_mut(|shapes| shapes.insert(kind, shape.clone()));
    Ok(shape)
}

/// The node for an operator or a context.
fn shared(kind: Kind) -> R<Value> {
    if let Some(node) = SHARED.with_borrow(|shared| shared.get(&kind).cloned()) {
        return Ok(node);
    }
    let class = shape(kind)?.class.clone();
    let node = Value::Instance(Rc::new(Instance { class, dict: RefCell::default() }));
    SHARED.with_borrow_mut(|shared| shared.insert(kind, node.clone()));
    Ok(node)
}

/// Makes the values of a tree.
struct Maker {
    place: [Text; 4],
}

impl Maker {
    fn new() -> Self {
        Self { place: PLACE.map(intern) }
    }

    fn make(&self, item: &Item) -> R<Value> {
        Ok(match item {
            Item::Nothing => Value::None,
            Item::Value(value) => value.clone(),
            Item::Mark(kind) => shared(*kind)?,
            Item::List(items) => Value::list(items.iter().map(|item| self.make(item)).collect::<R<_>>()?),
            Item::Imaginary => return unsupported("a complex number"),
            Item::Matched | Item::Token(_) => return unsupported("a node without a value"),
            Item::Node(node) => {
                let shape = shape(node.kind)?;
                let mut dict = AttrMap::with_capacity(shape.fields.len().saturating_add(PLACE.len()));
                for (index, field) in shape.fields.iter().enumerate() {
                    let value = match node.field(index) {
                        Item::Nothing | Item::Matched if field.default == Default::Empty => Value::list(Vec::new()),
                        item => self.make(item)?,
                    };
                    dict.append(&field.name, value);
                }
                if shape.placed {
                    let (start, end) = (node.start, node.end);
                    let column = |column: Option<usize>| {
                        Value::Int(column.map_or(-1, |column| i64::try_from(column).unwrap_or(i64::MAX)))
                    };
                    let [line, start_column, end_line, end_column] = &self.place;
                    dict.append(line, Value::Int(start.line.into()));
                    dict.append(start_column, column(start.column));
                    dict.append(end_line, Value::Int(end.line.into()));
                    dict.append(end_column, column(end.column));
                }
                Value::Instance(Rc::new(Instance { class: shape.class.clone(), dict: RefCell::new(dict) }))
            }
        })
    }
}

// ------------------------------------------------------------------ nodes as objects

fn node(value: &Value) -> Option<(&Rc<Instance>, Option<&'static Class>)> {
    let Value::Instance(inst) = value else { return None };
    if let Layout::Node(class) = &inst.class.layout { Some((inst, *class)) } else { None }
}

/// The node if it is of this class.
fn of(value: &Value, kind: Kind) -> Option<&Rc<Instance>> {
    node(value).filter(|(_, class)| class.is_some_and(|class| class.kind == kind)).map(|(inst, _)| inst)
}

/// A field, which the class may give instead.
fn field(inst: &Instance, name: &str) -> Option<Value> {
    let own = inst.dict.borrow().get(name).cloned();
    own.or_else(|| inst.class.lookup(name).filter(|_| !name.starts_with('_')))
}

/// `ast.Name(...)`.
pub fn instantiate(class: &Rc<ClassObj>, own: Option<&'static Class>, args: Vec<Value>, kw: Kw) -> R<Value> {
    let fields: Vec<(&str, Default)> = own.into_iter().flat_map(fields_of).collect();
    if args.len() > fields.len() {
        return unsupported(format!("the arguments of ast.{}", class.name));
    }
    let mut dict = AttrMap::with_capacity(fields.len().saturating_add(PLACE.len()));
    for ((name, _), value) in fields.iter().zip(args) {
        dict.append(&intern(name), value);
    }
    let placed = matches!(class.lookup("_attributes"), Some(Value::Tuple(names)) if !names.is_empty());
    for (name, value) in kw {
        let known = fields.iter().any(|(field, _)| **field == *name) || placed && PLACE.contains(&&*name);
        if !known || dict.contains_key(&name) {
            return unsupported(format!("the argument {name} of ast.{}", class.name));
        }
        dict.append(&intern(&name), value);
    }
    for (name, default) in fields {
        if dict.contains_key(name) {
            continue;
        }
        match default {
            Default::Empty => dict.append(&intern(name), Value::list(Vec::new())),
            Default::Nothing => {}
            Default::Required if name == "ctx" => dict.append(&intern(name), shared(Kind::Load)?),
            Default::Required => return unsupported(format!("ast.{} without {name}", class.name)),
        }
    }
    Ok(Value::Instance(Rc::new(Instance { class: class.clone(), dict: RefCell::new(dict) })))
}

/// `repr` of a node, which shows three levels.
pub fn repr(interp: &mut Interp, inst: &Instance) -> R<String> {
    let mut out = String::new();
    write_repr(interp, inst, 3, &mut out)?;
    Ok(out)
}

fn write_repr(interp: &mut Interp, inst: &Instance, depth: usize, out: &mut String) -> R<()> {
    out.push_str(&inst.class.name);
    let Layout::Node(class) = &inst.class.layout else { return unsupported("repr of a node") };
    if depth == 0 {
        out.push_str("(...)");
        return Ok(());
    }
    let depth = depth.saturating_sub(1);
    out.push('(');
    for (index, (name, _)) in class.iter().flat_map(|class| fields_of(class)).enumerate() {
        let Some(value) = field(inst, name) else { return unsupported("repr of a node without a field") };
        super::value::repr_separator(index, out);
        out.push_str(name);
        out.push('=');
        let (items, open, close) = match &value {
            Value::List(items) => (items.borrow().clone(), '[', ']'),
            Value::Tuple(items) if items.labels().is_none() => (items.to_vec(), '(', ')'),
            _ => {
                write_part(interp, &value, depth, out)?;
                continue;
            }
        };
        out.push(open);
        for (index, item) in items.iter().enumerate() {
            let last = index.saturating_add(1) == items.len();
            if index > 0 && !last {
                continue;
            }
            if items.len() > 2 && last {
                out.push_str(", ...");
            }
            super::value::repr_separator(index, out);
            write_part(interp, item, depth, out)?;
        }
        out.push(close);
    }
    out.push(')');
    Ok(())
}

fn write_part(interp: &mut Interp, value: &Value, depth: usize, out: &mut String) -> R<()> {
    if let Some((inst, _)) = node(value) {
        return write_repr(interp, inst, depth, out);
    }
    out.push_str(&interp.repr(value)?);
    Ok(())
}

// ------------------------------------------------------------------ functions

pub fn function(interp: &mut Interp, name: &str, args: &[Value], mut kw: Kw) -> R<Value> {
    match (name, args) {
        ("parse", _) => parse(interp, args, kw),
        ("dump", [tree, rest @ ..]) => {
            let mut rest = rest.iter().cloned();
            let truth = |value: Option<Value>, default: bool| value.map_or(default, |value| value.truthy());
            let named = truth(rest.next().or_else(|| take_kw(&mut kw, "annotate_fields")), true);
            let placed = truth(rest.next().or_else(|| take_kw(&mut kw, "include_attributes")), false);
            let indent = match take_kw(&mut kw, "indent") {
                None | Some(Value::None) => None,
                Some(Value::Str(indent)) => Some(indent.to_string()),
                Some(Value::Int(count)) => Some(" ".repeat(usize::try_from(count).unwrap_or(0))),
                Some(_) => return unsupported("the indent of ast.dump()"),
            };
            let empty = truth(take_kw(&mut kw, "show_empty"), false);
            no_kw(&kw, "dump")?;
            if rest.next().is_some() || node(tree).is_none() {
                return unsupported("the arguments of ast.dump()");
            }
            Dump { named, placed, indent, empty }.show(interp, tree, 0).map(|(text, _)| Value::string(text))
        }
        ("walk" | "iter_child_nodes" | "iter_fields", [tree]) if node(tree).is_some() => {
            no_kw(&kw, name)?;
            let steps = match name {
                "walk" => Steps::Walk(VecDeque::from([tree.clone()])),
                "iter_child_nodes" => Steps::Items(children(tree).into()),
                _ => Steps::Items(fields(tree).into_iter().map(|(name, value)| pair(name, value)).collect()),
            };
            Ok(wrap(Walk(RefCell::new(steps))))
        }
        ("get_docstring", [tree, rest @ ..]) => {
            let clean = rest.first().cloned().or_else(|| take_kw(&mut kw, "clean")).is_none_or(|clean| clean.truthy());
            no_kw(&kw, name)?;
            docstring(tree, clean)
        }
        ("get_source_segment", [Value::Str(source), tree]) => {
            let padded = take_kw(&mut kw, "padded").is_some_and(|padded| padded.truthy());
            no_kw(&kw, name)?;
            segment(source, tree, padded)
        }
        ("literal_eval", [value]) => {
            no_kw(&kw, name)?;
            let tree = match value {
                Value::Str(source) => {
                    let source = source.trim_start_matches([' ', '\t']);
                    read(interp, source, "<unknown>", true)?
                }
                value => value.clone(),
            };
            let tree = of(&tree, Kind::Expression).and_then(|tree| field(tree, "body")).unwrap_or(tree);
            literal(interp, &tree)
        }
        _ => unsupported(format!("ast.{name} with these arguments")),
    }
}

/// `ast.parse(source, filename, mode)`.
fn parse(interp: &mut Interp, args: &[Value], mut kw: Kw) -> R<Value> {
    let mut args = args.iter().cloned();
    let source = match args.next().or_else(|| take_kw(&mut kw, "source")) {
        Some(Value::Str(source)) => source.to_string(),
        Some(Value::Bytes(bytes)) => {
            let source = std::str::from_utf8(&bytes).ok().filter(|source| {
                !source.starts_with('\u{feff}') && !source.lines().take(2).any(|line| line.contains("coding"))
            });
            source.map_or_else(|| unsupported("the encoding of a source"), |source| Ok(source.to_owned()))?
        }
        _ => return unsupported("the source for ast.parse()"),
    };
    let file = match args.next().or_else(|| take_kw(&mut kw, "filename")) {
        None => "<unknown>".into(),
        Some(Value::Str(file)) => file,
        Some(_) => return unsupported("the file name for ast.parse()"),
    };
    let expression = match args.next().or_else(|| take_kw(&mut kw, "mode")) {
        None => false,
        Some(Value::Str(mode)) if matches!(&*mode, "exec" | "eval") => &*mode == "eval",
        Some(_) => return unsupported("the mode of ast.parse()"),
    };
    let plain = take_kw(&mut kw, "type_comments").is_none_or(|comments| !comments.truthy());
    if !plain || args.next().is_some() || !kw.is_empty() {
        return unsupported("the arguments of ast.parse()");
    }
    read(interp, &source, &file, expression)
}

fn read(interp: &mut Interp, source: &str, file: &str, expression: bool) -> R<Value> {
    let parsed = grammar::parse(source, expression, Origin::Text).or_else(unsupported)?;
    for (line, letter) in &parsed.warnings {
        interp.invalid_escape(&file.into(), *line, *letter)?;
    }
    match parsed.tree {
        Ok(tree) => Maker::new().make(&Item::Node(tree)),
        Err(mistake) => {
            // Where there is such a file, the line is read from there.
            if !expression && std::path::Path::new(file).exists() {
                return unsupported("a mistake in the source of a file");
            }
            Err(error(&mistake.failure, file))
        }
    }
}

/// The exception for a mistake in a source.
fn error(failure: &Failure, file: &str) -> Ex {
    let kind = match failure.kind {
        Trouble::Syntax => ExcKind::SyntaxError,
        Trouble::Indentation => ExcKind::IndentationError,
        Trouble::Tab => ExcKind::TabError,
    };
    let column =
        |column: Option<usize>| Value::Int(column.map_or(-1, |column| i64::try_from(column).unwrap_or(i64::MAX)));
    let (start, end) = (failure.start, failure.end);
    let message = Value::str(&failure.message);
    let place = [
        ("filename", Value::str(file)),
        ("lineno", Value::Int(start.line.into())),
        ("offset", column(start.column)),
        ("text", Value::str(&failure.text)),
        ("end_lineno", Value::Int(end.line.into())),
        ("end_offset", column(end.column)),
    ];
    let place_values = Value::tuple(place.iter().map(|(_, value)| value.clone()).collect());
    let mut object = ExcObj::new(kind, vec![message.clone(), place_values], true);
    let name = file.rsplit('/').next().unwrap_or(file);
    object.message = Some(format!("{} ({name}, line {})", failure.message, start.line).into());
    object.attrs = std::iter::once(("msg", message)).chain(place).collect();
    Ex::Py(Rc::new(object))
}

fn pair(name: &str, value: Value) -> Value {
    Value::tuple(vec![Value::Str(intern(name)), value])
}

fn fields(tree: &Value) -> Vec<(&'static str, Value)> {
    let Some((inst, Some(class))) = node(tree) else { return Vec::new() };
    fields_of(class).filter_map(|(name, _)| Some((name, field(inst, name)?))).collect()
}

fn children(tree: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    for (_, value) in fields(tree) {
        match value {
            Value::List(items) => out.extend(items.borrow().iter().filter(|item| node(item).is_some()).cloned()),
            value if node(&value).is_some() => out.push(value),
            _ => {}
        }
    }
    out
}

/// What the generators of the module go through.
#[derive(Debug)]
enum Steps {
    /// The nodes whose children come next.
    Walk(VecDeque<Value>),
    Items(VecDeque<Value>),
}

#[derive(Debug)]
struct Walk(RefCell<Steps>);

impl Extension for Walk {
    fn type_name(&self) -> &'static str {
        "generator"
    }

    fn iterate(&self, _interp: &mut Interp, this: &Rc<Obj>) -> R<Value> {
        Ok(Value::Obj(this.clone()))
    }

    fn next(&self, _interp: &mut Interp, _this: &Rc<Obj>) -> R<Option<Value>> {
        Ok(match &mut *self.0.borrow_mut() {
            Steps::Items(items) => items.pop_front(),
            Steps::Walk(nodes) => {
                let next = nodes.pop_front();
                nodes.extend(next.iter().flat_map(children));
                next
            }
        })
    }
}

fn docstring(tree: &Value, clean: bool) -> R<Value> {
    let kinds = [Kind::Module, Kind::FunctionDef, Kind::ClassDef, Kind::AsyncFunctionDef];
    let Some(tree) = kinds.iter().find_map(|kind| of(tree, *kind)) else {
        return unsupported("the docstring of something else");
    };
    let Some(Value::List(body)) = field(tree, "body") else { return unsupported("a body that is no list") };
    let first = body.borrow().first().cloned();
    let value = first.as_ref().and_then(|first| field(of(first, Kind::Expr)?, "value"));
    let text = value.as_ref().and_then(|value| field(of(value, Kind::Constant)?, "value"));
    let Some(Value::Str(text)) = text else { return Ok(Value::None) };
    if !clean {
        return Ok(Value::Str(text));
    }
    let Value::Str(text) = super::strings::expandtabs(&text, None)? else { return unsupported("a docstring") };
    let blanks = |line: &str| line.len().saturating_sub(line.trim_start_matches(' ').len());
    let mut lines: Vec<&str> = text.split('\n').collect();
    let margin = lines.iter().skip(1).filter(|line| blanks(line) < line.len()).map(|line| blanks(line)).min();
    for (index, line) in lines.iter_mut().enumerate() {
        let cut = if index == 0 { blanks(line) } else { margin.unwrap_or(0) };
        *line = line.get(cut..).unwrap_or_default();
    }
    let start = lines.iter().take_while(|line| line.is_empty()).count();
    let end = lines.iter().rev().take_while(|line| line.is_empty()).count();
    let lines = lines.get(start..lines.len().saturating_sub(end)).unwrap_or_default();
    Ok(Value::string(lines.join("\n")))
}

/// The part of a source that a node was read from.
fn segment(source: &str, tree: &Value, padded: bool) -> R<Value> {
    let Some((inst, _)) = node(tree) else { return unsupported("the source of something else") };
    let mut place = [0_usize; 4];
    for (name, slot) in PLACE.iter().zip(&mut place) {
        match field(inst, name) {
            None | Some(Value::None) => return Ok(Value::None),
            Some(Value::Int(number)) if let Ok(number) = usize::try_from(number) => *slot = number,
            Some(_) => return unsupported("the place of a node"),
        }
    }
    if source.contains('\r') {
        return unsupported("a source with other line breaks");
    }
    let [line, column, end_line, end_column] = place;
    let lines: Vec<&str> = source.split_inclusive('\n').collect();
    let part = |line: usize, from: usize, to: Option<usize>| {
        let line = line.checked_sub(1).and_then(|line| lines.get(line));
        line.and_then(|line| line.get(from..to.unwrap_or(line.len())))
    };
    let mut out = String::new();
    let found = if line == end_line {
        part(line, column, Some(end_column)).map(|text| out.push_str(text))
    } else {
        if padded {
            let before = part(line, 0, Some(column)).unwrap_or_default();
            out.extend(before.chars().map(|c| if matches!(c, '\t' | '\x0c') { c } else { ' ' }));
        }
        out.extend(part(line, column, None));
        out.extend(lines.iter().take(end_line.saturating_sub(1)).skip(line).copied());
        part(end_line, 0, Some(end_column)).map(|text| out.push_str(text))
    };
    if found.is_some() { Ok(Value::string(out)) } else { unsupported("a node from another source") }
}

/// The value of a node that `ast.literal_eval` accepts.
fn literal(interp: &mut Interp, tree: &Value) -> R<Value> {
    let Some((inst, Some(class))) = node(tree) else { return unsupported("ast.literal_eval of something else") };
    let elements = |interp: &mut Interp, name: &str| -> R<Vec<Value>> {
        let Some(Value::List(items)) = field(inst, name) else { return unsupported("a changed node") };
        let items = items.borrow().clone();
        items.iter().map(|item| literal(interp, item)).collect()
    };
    match class.kind {
        Kind::Constant => return field(inst, "value").map_or_else(|| unsupported("a changed node"), Ok),
        Kind::Tuple => return elements(interp, "elts").map(Value::tuple),
        Kind::List => return elements(interp, "elts").map(Value::list),
        Kind::Set => {
            let items = elements(interp, "elts")?;
            if !items.iter().all(is_hashable) {
                return unsupported("a value that cannot be in a set");
            }
            return Ok(Value::set(items.into_iter().map(Key).collect::<KeySet>()));
        }
        Kind::Dict => {
            // One that is unpacked has no key.
            let mut map = Map::default();
            for (key, value) in elements(interp, "keys")?.into_iter().zip(elements(interp, "values")?) {
                if !is_hashable(&key) {
                    return unsupported("a value that cannot be a key");
                }
                map.insert(Key(key), value);
            }
            return Ok(Value::dict(map));
        }
        Kind::UnaryOp => {
            let operand = field(inst, "operand").and_then(|operand| field(of(&operand, Kind::Constant)?, "value"));
            let operator = field(inst, "op").unwrap_or(Value::None);
            match (operand, of(&operator, Kind::UAdd), of(&operator, Kind::USub)) {
                (Some(number @ (Value::Int(_) | Value::Float(_) | Value::BigInt(_))), Some(_), _) => return Ok(number),
                (Some(Value::Float(number)), _, Some(_)) => return Ok(Value::Float(-number)),
                (Some(number @ (Value::Int(_) | Value::BigInt(_))), _, Some(_)) => {
                    return interp.binop(super::ast::BinOp::Sub, Value::Int(0), number);
                }
                _ => {}
            }
        }
        Kind::Call | Kind::BinOp => {
            let callee = field(inst, "func").and_then(|callee| field(of(&callee, Kind::Name)?, "id"));
            if matches!(callee, Some(Value::Str(name)) if &*name == "set") {
                return unsupported("ast.literal_eval of set()");
            }
        }
        _ => {}
    }
    let line = field(inst, "lineno").map_or(String::new(), |line| format!(" on line {}", line.repr_string()));
    let shown = repr(interp, inst)?;
    Err(Interp::exc(ExcKind::ValueError, format!("malformed node or string{line}: {shown}")))
}

/// `ast.dump`.
struct Dump {
    named: bool,
    placed: bool,
    indent: Option<String>,
    empty: bool,
}

impl Dump {
    /// The text of a value, and whether it is simple enough to stand on a line with others.
    fn show(&self, interp: &mut Interp, value: &Value, level: usize) -> R<(String, bool)> {
        let level = level.saturating_add(1);
        let lines = self.indent.as_ref().map(|indent| format!("\n{}", indent.repeat(level)));
        let between = lines.as_ref().map_or_else(|| ", ".to_owned(), |line| format!(",{line}"));
        let prefix = lines.unwrap_or_default();
        if let Value::List(items) = value {
            let items = items.borrow().clone();
            if items.is_empty() {
                return Ok(("[]".into(), true));
            }
            let items: Vec<String> =
                items.iter().map(|item| Ok(self.show(interp, item, level)?.0)).collect::<R<_>>()?;
            return Ok((format!("[{prefix}{}]", items.join(&between)), false));
        }
        let Some((inst, class)) = node(value) else { return Ok((interp.repr(value)?, true)) };
        let (args, simple) = self.args(interp, inst, class, level)?;
        let name = &inst.class.name;
        if simple && args.len() <= 3 {
            return Ok((format!("{name}({})", args.join(", ")), args.is_empty()));
        }
        Ok((format!("{name}({prefix}{})", args.join(&between)), false))
    }

    fn args(
        &self,
        interp: &mut Interp,
        inst: &Instance,
        class: Option<&'static Class>,
        level: usize,
    ) -> R<(Vec<String>, bool)> {
        let (mut args, mut skipped, mut simple) = (Vec::new(), Vec::new(), true);
        let mut named = self.named;
        for (name, default) in class.into_iter().flat_map(fields_of) {
            let value = field(inst, name);
            let Some(value) = value.filter(|value| default != Default::Nothing || !matches!(value, Value::None)) else {
                named = true;
                continue;
            };
            if !self.empty {
                let blank = match &value {
                    Value::List(items) if items.borrow().is_empty() => Some(default == Default::Empty),
                    value if of(value, Kind::Load).is_some() => Some(name == "ctx"),
                    _ => None,
                };
                if blank == Some(true) {
                    if !named {
                        skipped.push(if name == "ctx" { "Load()".to_owned() } else { "[]".to_owned() });
                    }
                    continue;
                }
                if !named {
                    args.append(&mut skipped);
                }
            }
            let (text, plain) = self.show(interp, &value, level)?;
            simple &= plain;
            args.push(if named { format!("{name}={text}") } else { text });
        }
        let has_place = matches!(inst.class.lookup("_attributes"), Some(Value::Tuple(all)) if !all.is_empty());
        for name in PLACE.iter().filter(|_| self.placed && has_place) {
            let optional = inst.class.lookup(name).is_some();
            let value = field(inst, name).filter(|value| !optional || !matches!(value, Value::None));
            let Some(value) = value else { continue };
            let (text, plain) = self.show(interp, &value, level)?;
            simple &= plain;
            args.push(format!("{name}={text}"));
        }
        Ok((args, simple))
    }
}
