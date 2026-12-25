//! `xml.etree.ElementTree`: elements, trees and the functions that make them.

mod parser;
mod path;
mod writer;

use super::builtins::{Kw, no_kw, take_kw};
use super::extension::{Extension, cast, wrap};
use super::interp::{Ex, Interp, R, unsupported};
use super::library::{Frame, Frames, inside};
use super::objects::Obj;
use super::shared::Text;
use super::value::{ExcKind, Key, Map, Value};
use std::cell::RefCell;
use std::rc::Rc;

/// The attributes of these objects.
pub const ATTRS: &[&str] = &[
    "append", "attrib", "clear", "extend", "find", "findall", "findtext", "get", "getroot", "insert", "items", "iter",
    "iterfind", "itertext", "keys", "position", "remove", "set", "tag", "tail", "text", "write",
];

const FILE: &str = "xml/etree/ElementTree.py";
/// The frames of `parse()` for a file that cannot be opened.
const OPEN: Frames = &[
    Frame::call(FILE, "parse", "tree.parse(source, parser)", "tree.parse("),
    Frame::statement(FILE, "parse", "source = open(source, \"rb\")"),
];

/// The frames of `parse()` for a document with an error.
const PARSE: Frames = &[
    Frame::call(FILE, "parse", "tree.parse(source, parser)", "tree.parse("),
    Frame::call(FILE, "parse", "self._root = parser._parse_whole(source)", "parser._parse_whole("),
];
/// The frames of `fromstring()` for an error in a document, and for one that ends too early.
const FEED: Frames = &[Frame::call(FILE, "XML", "parser.feed(text)", "parser.feed(")];
const CLOSE: Frames = &[Frame::call(FILE, "XML", "return parser.close()", "parser.close(")];

/// The attributes of an element, as they were parsed until the program asks for the dictionary.
#[derive(Debug)]
enum Attributes {
    Parsed(Vec<(Value, Value)>),
    Dict(Value),
}

/// An `Element`.
#[derive(Debug)]
struct Element {
    tag: RefCell<Value>,
    attributes: RefCell<Attributes>,
    text: RefCell<Value>,
    tail: RefCell<Value>,
    children: RefCell<Vec<Rc<Obj>>>,
}

impl Element {
    fn new(tag: Value, attributes: Attributes) -> Self {
        Self {
            tag: tag.into(),
            attributes: attributes.into(),
            text: Value::None.into(),
            tail: Value::None.into(),
            children: Vec::new().into(),
        }
    }

    fn object(self) -> Rc<Obj> {
        Rc::new(Obj::Extension(Box::new(self)))
    }

    fn has_tag(&self, tag: &str) -> bool {
        matches!(&*self.tag.borrow(), Value::Str(own) if **own == *tag)
    }

    /// The value of an attribute.
    fn get(&self, name: &str) -> Option<Value> {
        match &*self.attributes.borrow() {
            Attributes::Parsed(all) => {
                let found = all.iter().find(|(key, _)| matches!(key, Value::Str(key) if **key == *name));
                found.map(|(_, value)| value.clone())
            }
            Attributes::Dict(Value::Dict(all)) => all.borrow().map.get(&Key(Value::str(name))).cloned(),
            Attributes::Dict(_) => None,
        }
    }

    /// The dictionary of attributes.
    fn attrib(&self) -> Value {
        let mut attributes = self.attributes.borrow_mut();
        if let Attributes::Parsed(all) = &mut *attributes {
            let mut map = Map::with_capacity(all.len());
            for (key, value) in all.drain(..) {
                map.insert(Key(key), value);
            }
            *attributes = Attributes::Dict(Value::dict(map));
        }
        match &*attributes {
            Attributes::Dict(dict) => dict.clone(),
            Attributes::Parsed(_) => Value::None,
        }
    }

    fn child(&self, index: usize) -> Option<Rc<Obj>> {
        self.children.borrow().get(index).cloned()
    }

    fn children_value(&self) -> Value {
        Value::list(self.children.borrow().iter().cloned().map(Value::Obj).collect())
    }

    /// A method that looks for elements by a path.
    fn search(this: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
        let [path, default, namespaces] = if name == "findtext" {
            arguments(name, ["path", "default", "namespaces"], args, kw)?
        } else {
            let [path, namespaces] = arguments(name, ["path", "namespaces"], args, kw)?;
            [path, None, namespaces]
        };
        let Some(Value::Str(path)) = path else { return unsupported("a path that is not a string") };
        let found = path::find(this, &path, namespaces.as_ref(), !matches!(name, "findall" | "iterfind"))?;
        Ok(match name {
            "find" => found.into_iter().next().map_or(Value::None, Value::Obj),
            "findtext" => match found.first().and_then(|found| element(found)).map(|found| found.text.borrow().clone())
            {
                None => default.unwrap_or(Value::None),
                Some(Value::None) => Value::str(""),
                Some(text) => text,
            },
            "iterfind" => {
                let changes = changes();
                wrap(Walk { state: RefCell::new(Going::Found { left: found.into_iter(), changes }) })
            }
            _ => Value::list(found.into_iter().map(Value::Obj).collect()),
        })
    }

    /// A method that changes which children there are.
    fn change(&self, name: &str, args: &[Value], kw: &Kw) -> R<Value> {
        no_kw(kw, name)?;
        CHANGES.set(changes().wrapping_add(1));
        let mut children = self.children.borrow_mut();
        match (name, args) {
            ("append", [Value::Obj(child)]) if element(child).is_some() => children.push(child.clone()),
            ("insert", [Value::Int(at), Value::Obj(child)]) if element(child).is_some() => {
                let distance = usize::try_from(at.unsigned_abs()).unwrap_or(usize::MAX);
                let at = if *at < 0 { children.len().saturating_sub(distance) } else { distance.min(children.len()) };
                children.insert(at, child.clone());
            }
            ("remove", [Value::Obj(child)]) => {
                let Some(at) = children.iter().position(|other| Rc::ptr_eq(other, child)) else {
                    return Err(Interp::exc_inexact(ExcKind::ValueError, "Element.remove(x): element not found"));
                };
                children.remove(at);
            }
            ("clear", []) => {
                children.clear();
                *self.attributes.borrow_mut() = Attributes::Parsed(Vec::new());
                *self.text.borrow_mut() = Value::None;
                *self.tail.borrow_mut() = Value::None;
            }
            _ => return unsupported(format!("the arguments of Element.{name}()")),
        }
        Ok(Value::None)
    }
}

impl Extension for Element {
    fn type_name(&self) -> &'static str {
        "xml.etree.ElementTree.Element"
    }

    fn truthy(&self) -> bool {
        super::value::mark_unreproducible("the truth of an element, which gives a warning");
        true
    }

    fn attr(&self, _interp: &mut Interp, name: &str) -> R<Option<Value>> {
        Ok(Some(match name {
            "tag" => self.tag.borrow().clone(),
            "text" => self.text.borrow().clone(),
            "tail" => self.tail.borrow().clone(),
            "attrib" => self.attrib(),
            _ => return Ok(None),
        }))
    }

    fn set_attr(&self, _interp: &mut Interp, name: &str, value: Value) -> R<()> {
        let place = match name {
            "tag" => &self.tag,
            "text" => &self.text,
            "tail" => &self.tail,
            _ => return unsupported(format!("assigning Element.{name}")),
        };
        place.replace(value);
        Ok(())
    }

    fn method(&self, interp: &mut Interp, this: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
        match name {
            "find" | "findall" | "findtext" | "iterfind" => Self::search(this, name, args, kw),
            "append" | "insert" | "remove" | "clear" => self.change(name, &args, &kw),
            "extend" => {
                let [Some(items)] = arguments(name, ["elements"], args, kw)? else { return unsupported(name) };
                for item in interp.collect_values(&items)? {
                    self.change("append", &[item], &Kw::new())?;
                }
                Ok(Value::None)
            }
            "get" => {
                let [Some(Value::Str(key)), default] = arguments(name, ["key", "default"], args, kw)? else {
                    return unsupported("the arguments of Element.get()");
                };
                Ok(self.get(&key).or(default).unwrap_or(Value::None))
            }
            "set" => {
                let [Some(key @ Value::Str(_)), Some(value)] = arguments(name, ["key", "value"], args, kw)? else {
                    return unsupported("the arguments of Element.set()");
                };
                if let Value::Dict(attributes) = self.attrib() {
                    attributes.borrow_mut().map.insert(Key(key), value);
                }
                Ok(Value::None)
            }
            "keys" | "items" => {
                let view = super::builtins::call_method(interp, self.attrib(), name, args, kw)?;
                interp.collect_values(&view).map(Value::list)
            }
            "iter" => {
                let [tag] = arguments(name, ["tag"], args, kw)?;
                let tag = match tag {
                    None | Some(Value::None) => None,
                    Some(Value::Str(tag)) => (*tag != *"*").then_some(tag),
                    Some(_) => return unsupported("a tag that is not a string"),
                };
                Ok(wrap(Walk::through(this, Seeks::Tag(tag))))
            }
            "itertext" => {
                let [] = arguments(name, [], args, kw)?;
                Ok(wrap(Walk::through(this, Seeks::Text)))
            }
            _ => super::builtins::no_method(interp, &Value::Obj(this.clone()), name),
        }
    }

    fn iterate(&self, _interp: &mut Interp, this: &Rc<Obj>) -> R<Value> {
        Ok(wrap(Walk { state: RefCell::new(Going::Children { of: this.clone(), at: 0 }) }))
    }

    fn item(&self, interp: &mut Interp, index: &Value) -> R<Value> {
        interp.get_item(&self.children_value(), index).map_err(|error| match error {
            Ex::Py(exc) if exc.kind == ExcKind::IndexError => Interp::exc_inexact(exc.kind, "child index out of range"),
            _ => Ex::Unsupported("an index of an element".into()),
        })
    }

    fn slice(&self, lo: Option<i64>, hi: Option<i64>, step: i64) -> R<Value> {
        Interp::get_slice(&self.children_value(), lo, hi, Some(step))
    }

    fn len(&self) -> R<usize> {
        Ok(self.children.borrow().len())
    }
}

thread_local! {
    /// How often children were added or removed.
    static CHANGES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn changes() -> u64 {
    CHANGES.get()
}

fn element(object: &Obj) -> Option<&Element> {
    cast(object)
}

/// What a walk through a tree gives.
#[derive(Debug)]
enum Seeks {
    /// Elements, all or those with this tag.
    Tag(Option<Text>),
    Text,
}

#[derive(Debug)]
enum Going {
    /// The children of an element.
    Children { of: Rc<Obj>, at: usize },
    /// An element and all below it: those it is in, each with the next child to look at.
    Through { seeks: Seeks, start: Option<Rc<Obj>>, inside: Vec<(Rc<Obj>, usize)> },
    /// Elements that were found already, which is only right as long as nothing changes.
    Found { left: std::vec::IntoIter<Rc<Obj>>, changes: u64 },
}

/// An iterator over elements or their texts.
#[derive(Debug)]
struct Walk {
    state: RefCell<Going>,
}

impl Walk {
    fn through(start: &Rc<Obj>, seeks: Seeks) -> Self {
        Self { state: RefCell::new(Going::Through { seeks, start: Some(start.clone()), inside: Vec::new() }) }
    }
}

/// The next element or text of a walk through a tree.
fn step(seeks: &Seeks, start: &mut Option<Rc<Obj>>, inside: &mut Vec<(Rc<Obj>, usize)>) -> Option<Value> {
    let text = |value: &RefCell<Value>| Some(value.borrow().clone()).filter(Value::truthy);
    loop {
        let entered = if let Some(start) = start.take() {
            start
        } else {
            let (parent, at) = inside.last_mut()?;
            if let Some(child) = element(parent)?.child(*at) {
                *at = at.saturating_add(1);
                child
            } else {
                let (left, _) = inside.pop()?;
                if matches!(seeks, Seeks::Text)
                    && !inside.is_empty()
                    && let Some(tail) = text(&element(&left)?.tail)
                {
                    return Some(tail);
                }
                continue;
            }
        };
        inside.push((entered.clone(), 0));
        let own = element(&entered)?;
        match seeks {
            Seeks::Tag(None) => return Some(Value::Obj(entered)),
            Seeks::Tag(Some(tag)) if own.has_tag(tag) => return Some(Value::Obj(entered)),
            Seeks::Text if let Some(text) = text(&own.text) => return Some(text),
            _ => {}
        }
    }
}

impl Extension for Walk {
    fn type_name(&self) -> &'static str {
        "_elementtree._element_iterator"
    }

    fn iterate(&self, _interp: &mut Interp, this: &Rc<Obj>) -> R<Value> {
        Ok(Value::Obj(this.clone()))
    }

    fn next(&self, _interp: &mut Interp, _this: &Rc<Obj>) -> R<Option<Value>> {
        Ok(match &mut *self.state.borrow_mut() {
            Going::Children { of, at } => {
                let child = element(of).and_then(|of| of.child(*at));
                *at = at.saturating_add(1);
                child.map(Value::Obj)
            }
            Going::Through { seeks, start, inside } => step(seeks, start, inside),
            Going::Found { changes: known, .. } if *known != changes() => {
                return unsupported("a tree that changes during iterfind()");
            }
            Going::Found { left, .. } => left.next().map(Value::Obj),
        })
    }
}

/// An `ElementTree`.
#[derive(Debug)]
struct Tree(Rc<Obj>);

impl Extension for Tree {
    fn type_name(&self) -> &'static str {
        "xml.etree.ElementTree.ElementTree"
    }

    fn in_python(&self) -> bool {
        true
    }

    fn method(&self, interp: &mut Interp, this: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
        let Some(root) = element(&self.0) else { return unsupported("an empty ElementTree") };
        match name {
            "getroot" => {
                let [] = arguments(name, [], args, kw)?;
                Ok(Value::Obj(self.0.clone()))
            }
            "find" | "findall" | "findtext" | "iterfind" if !matches!(args.first(), Some(Value::Str(path)) if path.starts_with('/')) => {
                Element::search(&self.0, name, args, kw)
            }
            "iter" => root.method(interp, &self.0, name, args, kw),
            "write" => writer::write(interp, &self.0, args, kw),
            _ => super::builtins::no_method(interp, &Value::Obj(this.clone()), name),
        }
    }
}

/// The arguments of a function by their names.
fn arguments<const N: usize>(name: &str, names: [&str; N], args: Vec<Value>, mut kw: Kw) -> R<[Option<Value>; N]> {
    if args.len() > N {
        return unsupported(format!("{name}() with {} arguments", args.len()));
    }
    let mut args = args.into_iter();
    let found = names.map(|name| args.next().or_else(|| take_kw(&mut kw, name)));
    no_kw(&kw, name)?;
    Ok(found)
}

/// The element that an argument is, or the root of the tree.
fn root(value: Option<Value>) -> R<Rc<Obj>> {
    match value {
        Some(Value::Obj(object)) if element(&object).is_some() => Ok(object),
        Some(Value::Obj(ref object)) if let Some(tree) = cast::<Tree>(object) => Ok(tree.0.clone()),
        _ => unsupported("an argument that is no element"),
    }
}

/// `ElementTree.parse(source)`.
fn parse(interp: &Interp, source: &Value) -> R<Value> {
    let data = match source {
        Value::Obj(file) if matches!(&**file, Obj::File(_)) => super::fs::read_bytes(file)?,
        _ => {
            let path = super::fs::fspath(source)?;
            super::fs::read_file(interp, &path).map(Value::bytes).map_err(|error| inside(error, OPEN))?
        }
    };
    Ok(wrap(Tree(parser::parse(&data).map_err(|error| inside(error, PARSE))?)))
}

pub fn function(interp: &Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    match name {
        "parse" => {
            let [Some(source)] = arguments(name, ["source"], args, kw)? else { return unsupported("parse()") };
            parse(interp, &source)
        }
        "fromstring" | "XML" => {
            let [Some(text)] = arguments(name, ["text"], args, kw)? else { return unsupported("fromstring()") };
            let frames = |error: &Ex| match error {
                Ex::Py(exc) if exc.text().starts_with("no element found") => CLOSE,
                _ => FEED,
            };
            parser::parse(&text).map(Value::Obj).map_err(|error| {
                let frames = frames(&error);
                inside(error, frames)
            })
        }
        "Element" | "SubElement" => {
            let mut args = args.into_iter();
            let parent = if name == "SubElement" { args.next() } else { None };
            let (Some(tag @ Value::Str(_)), attributes, None) = (args.next(), args.next(), args.next()) else {
                return unsupported(format!("the arguments of {name}()"));
            };
            let mut map = match attributes.or_else(|| take_kw(&mut kw, "attrib")) {
                None => Map::default(),
                Some(Value::Dict(attributes)) => attributes.borrow().map.clone(),
                Some(_) => return unsupported("attributes that are no dictionary"),
            };
            for (name, value) in kw {
                map.insert(Key(Value::Str(name)), value);
            }
            let made = Value::Obj(Element::new(tag, Attributes::Dict(Value::dict(map))).object());
            if name == "SubElement" {
                let parent = root(parent)?;
                let Some(parent) = element(&parent) else { return unsupported("the parent of a SubElement") };
                parent.change("append", std::slice::from_ref(&made), &Kw::new())?;
            }
            Ok(made)
        }
        "ElementTree" => match arguments(name, ["element", "file"], args, kw)? {
            [Some(made), None] => Ok(wrap(Tree(root(Some(made))?))),
            [None, Some(file)] => parse(interp, &file),
            _ => unsupported("an ElementTree without a root"),
        },
        "tostring" => writer::tostring(args, kw),
        "indent" => writer::indent(args, kw),
        _ => unsupported(format!("xml.etree.ElementTree.{name}")),
    }
}
