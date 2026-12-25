//! Paths to elements: the part of `XPath` that `ElementPath.py` knows, with its order of results.

use super::super::interp::{Interp, R, unsupported};
use super::super::objects::Obj;
use super::super::value::{Key, Value};
use super::{Element, Seeks, element, step};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::rc::Rc;

/// Which tags a step takes.
enum Test {
    Any,
    Exact(String),
    /// Of any namespace, or none.
    Local(String),
    /// Of this namespace, with its braces.
    Space(String),
    NoSpace,
}

impl Test {
    fn new(tag: &str) -> Self {
        match tag {
            "*" | "{*}*" => Self::Any,
            "{}*" => Self::NoSpace,
            _ if let Some(local) = tag.strip_prefix("{*}") => Self::Local(local.to_string()),
            _ if let Some(space) = tag.strip_suffix('*').filter(|space| space.ends_with('}')) => {
                Self::Space(space.to_string())
            }
            _ => Self::Exact(tag.strip_prefix("{}").unwrap_or(tag).to_string()),
        }
    }

    fn takes(&self, element: &Element) -> bool {
        let tag = element.tag.borrow();
        let Value::Str(tag) = &*tag else { return false };
        match self {
            Self::Any => true,
            Self::Exact(name) => **tag == **name,
            Self::Local(name) => {
                tag.strip_suffix(name.as_str()).is_some_and(|space| space.is_empty() || space.ends_with('}'))
            }
            Self::Space(space) => tag.starts_with(space.as_str()),
            Self::NoSpace => !tag.starts_with('{'),
        }
    }
}

/// A condition in brackets.
enum Condition {
    Attribute(String),
    AttributeIs(String, String, bool),
    Holds(Vec<Step>),
    /// Whether the text of the element or of one below is or is not this.
    TextIs(Vec<Step>, String, bool),
    /// Which of the siblings with the same tag it is, from the end if negative.
    Place(i64),
}

enum Step {
    Itself,
    Child(Test),
    Descendant(Test),
    Parent,
    Where(Condition),
}

/// The elements a path leads to, or only the first.
pub fn find(from: &Rc<Obj>, path: &str, namespaces: Option<&Value>, first: bool) -> R<Vec<Rc<Obj>>> {
    let steps = steps(path, namespaces)?;
    let mut found = Vec::new();
    let parents = Parents::new(from, &steps);
    let _ = follow(&steps, from, &parents, &mut |element| {
        found.push(element.clone());
        if first { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
    });
    Ok(found)
}

/// The parent of each element below the start, if a step needs it.
struct Parents {
    of: HashMap<*const Obj, Rc<Obj>>,
    /// The parents that a step led to already.
    given: RefCell<Vec<(*const Step, *const Obj)>>,
}

impl Parents {
    fn new(root: &Rc<Obj>, steps: &[Step]) -> Self {
        let mut of = HashMap::new();
        if steps.iter().any(|step| matches!(step, Step::Parent | Step::Where(Condition::Place(_)))) {
            let mut left = vec![root.clone()];
            while let Some(parent) = left.pop() {
                for child in element(&parent).into_iter().flat_map(|parent| parent.children.borrow().clone()) {
                    of.insert(Rc::as_ptr(&child), parent.clone());
                    left.push(child);
                }
            }
        }
        Self { of, given: RefCell::new(Vec::new()) }
    }
}

type Take<'a> = dyn FnMut(&Rc<Obj>) -> ControlFlow<()> + 'a;

/// Gives `take` every element that the steps lead to.
fn follow(steps: &[Step], from: &Rc<Obj>, parents: &Parents, take: &mut Take<'_>) -> ControlFlow<()> {
    let Some((first, rest)) = steps.split_first() else { return take(from) };
    let Some(own) = element(from) else { return ControlFlow::Continue(()) };
    match first {
        Step::Itself => follow(rest, from, parents, take),
        Step::Child(test) => {
            let mut at = 0_usize;
            while let Some(child) = own.child(at) {
                at = at.saturating_add(1);
                if element(&child).is_some_and(|child| test.takes(child)) {
                    follow(rest, &child, parents, take)?;
                }
            }
            ControlFlow::Continue(())
        }
        Step::Descendant(test) => {
            let (mut start, mut inside) = (Some(from.clone()), Vec::new());
            while let Some(Value::Obj(below)) = step(&Seeks::Tag(None), &mut start, &mut inside) {
                if !Rc::ptr_eq(&below, from) && element(&below).is_some_and(|below| test.takes(below)) {
                    follow(rest, &below, parents, take)?;
                }
            }
            ControlFlow::Continue(())
        }
        Step::Parent => {
            let Some(parent) = parents.of.get(&Rc::as_ptr(from)) else { return ControlFlow::Continue(()) };
            let key = (std::ptr::from_ref(first), Rc::as_ptr(parent));
            if parents.given.borrow().contains(&key) {
                return ControlFlow::Continue(());
            }
            parents.given.borrow_mut().push(key);
            follow(rest, parent, parents, take)
        }
        Step::Where(condition) if condition.is_met(from, own, parents) => follow(rest, from, parents, take),
        Step::Where(_) => ControlFlow::Continue(()),
    }
}

/// All text in an element.
fn whole_text(object: &Rc<Obj>) -> String {
    let (mut start, mut inside, mut text) = (Some(object.clone()), Vec::new(), String::new());
    while let Some(part) = step(&Seeks::Text, &mut start, &mut inside) {
        if let Value::Str(part) = part {
            text.push_str(&part);
        }
    }
    text
}

impl Condition {
    fn is_met(&self, object: &Rc<Obj>, own: &Element, parents: &Parents) -> bool {
        match self {
            Self::Attribute(name) => own.get(name).is_some_and(|value| !matches!(value, Value::None)),
            Self::AttributeIs(name, wanted, equal) => match own.get(name) {
                Some(Value::Str(value)) => (*value == **wanted) == *equal,
                _ => false,
            },
            Self::Holds(steps) => follow(steps, object, parents, &mut |_| ControlFlow::Break(())).is_break(),
            Self::TextIs(steps, wanted, equal) => {
                let mut met = |found: &Rc<Obj>| {
                    if (whole_text(found) == *wanted) == *equal {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    }
                };
                follow(steps, object, parents, &mut met).is_break()
            }
            Self::Place(place) => {
                let parent = parents.of.get(&Rc::as_ptr(object)).and_then(|parent| element(parent));
                let Some(parent) = parent else { return false };
                let tag = own.tag.borrow();
                let Value::Str(tag) = &*tag else { return false };
                let siblings = parent.children.borrow();
                let mut same = siblings.iter().filter(|child| element(child).is_some_and(|child| child.has_tag(tag)));
                let distance = usize::try_from(place.unsigned_abs()).unwrap_or(usize::MAX);
                let chosen = match place {
                    0.. => same.nth(distance),
                    _ => same.rev().nth(distance.saturating_sub(1)),
                };
                chosen.is_some_and(|chosen| Rc::ptr_eq(chosen, object))
            }
        }
    }
}

/// A part of a path: a sign or a literal, or else a tag with its namespace.
#[derive(Debug, PartialEq, Eq)]
enum Token<'a> {
    Sign(&'a str),
    Tag(String),
}

fn tokens<'a>(path: &'a str, namespaces: Option<&Value>) -> R<Vec<Token<'a>>> {
    let namespaces = match namespaces {
        None | Some(Value::None) => None,
        Some(Value::Dict(spaces)) => Some(spaces.borrow()),
        Some(_) => return unsupported("namespaces that are no dictionary"),
    };
    let space = |prefix: &str| match namespaces.as_ref()?.map.get(&Key(Value::str(prefix)))? {
        Value::Str(space) => Some(space.to_string()),
        _ => None,
    };
    let mut tokens = Vec::new();
    let (mut rest, mut attribute) = (path, false);
    while let Some(first) = rest.chars().next() {
        let sign = ["::", "//", "..", "()", "!="].into_iter().find(|sign| rest.starts_with(sign));
        let length = match first {
            '\'' | '"' => {
                let Some(length) = rest.get(1..).and_then(|rest| rest.find(first)) else {
                    return unsupported("a path with an open literal");
                };
                length.saturating_add(2)
            }
            _ if sign.is_some() => 2,
            '/' | '.' | '*' | ':' | '[' | ']' | '(' | ')' | '@' | '=' => 1,
            _ => 0,
        };
        if length > 0 {
            let Some((sign, after)) = rest.split_at_checked(length) else { return unsupported("a path") };
            attribute = sign == "@";
            tokens.push(Token::Sign(sign));
            rest = after;
            continue;
        }
        let name = if first == '{' { rest.find('}').map_or(0, |end| end.saturating_add(1)) } else { 0 };
        let ends = |c: char| c.is_whitespace() || matches!(c, '/' | '[' | ']' | '(' | ')' | '@' | '!' | '=');
        let after = rest.get(name..).unwrap_or_default();
        let length = name.saturating_add(after.find(ends).unwrap_or(after.len()));
        let Some((tag, after)) = rest.split_at_checked(length).filter(|_| length > name) else {
            return unsupported("a path with this character");
        };
        rest = after;
        tokens.push(Token::Tag(if first == '{' {
            tag.to_string()
        } else if let Some((prefix, local)) = tag.split_once(':') {
            let Some(space) = space(prefix) else { return unsupported("a prefix that is not in the namespaces") };
            format!("{{{space}}}{local}")
        } else if let Some(space) = space("").filter(|space| !space.is_empty() && !attribute) {
            format!("{{{space}}}{tag}")
        } else {
            tag.to_string()
        }));
        attribute = false;
    }
    Ok(tokens)
}

fn steps(path: &str, namespaces: Option<&Value>) -> R<Vec<Step>> {
    let whole = if path.ends_with('/') { format!("{path}*") } else { path.to_string() };
    if whole.starts_with('/') || whole.is_empty() {
        return Err(Interp::exc_inexact(
            super::super::value::ExcKind::SyntaxError,
            "cannot use absolute path on element",
        ));
    }
    let tokens = tokens(&whole, namespaces)?;
    let mut tokens = tokens.iter().peekable();
    let mut steps = Vec::new();
    while let Some(token) = tokens.next() {
        steps.push(match token {
            Token::Tag(tag) => Step::Child(Test::new(tag)),
            Token::Sign("*") => Step::Child(Test::Any),
            Token::Sign(".") => Step::Itself,
            Token::Sign("..") => Step::Parent,
            Token::Sign("//") => match tokens.next() {
                Some(Token::Tag(tag)) => Step::Descendant(Test::new(tag)),
                Some(Token::Sign("*")) => Step::Descendant(Test::Any),
                _ => return unsupported("this path"),
            },
            Token::Sign("[") => {
                let inside: Vec<&Token<'_>> = tokens.by_ref().take_while(|token| **token != Token::Sign("]")).collect();
                Step::Where(condition(&inside)?)
            }
            Token::Sign(_) => return unsupported("this path"),
        });
        tokens.next_if(|token| **token == Token::Sign("/"));
    }
    Ok(steps)
}

fn condition(tokens: &[&Token<'_>]) -> R<Condition> {
    let literal = |text: &str| {
        let quoted = text.starts_with(['\'', '"']);
        text.get(1..text.len().saturating_sub(1)).filter(|_| quoted).map(str::to_string)
    };
    let place = |tag: &str| tag.parse::<i64>().ok();
    let below = |tag: &str| vec![Step::Child(Test::new(tag))];
    Ok(match tokens {
        [Token::Sign("@"), Token::Tag(name)] => Condition::Attribute(name.clone()),
        [Token::Sign("@"), Token::Tag(name), Token::Sign(sign @ ("=" | "!=")), Token::Sign(text)]
            if let Some(text) = literal(text) =>
        {
            Condition::AttributeIs(name.clone(), text, *sign == "=")
        }
        [Token::Sign("."), Token::Sign(sign @ ("=" | "!=")), Token::Sign(text)] if let Some(text) = literal(text) => {
            Condition::TextIs(Vec::new(), text, *sign == "=")
        }
        [Token::Tag(tag)] if let Some(place) = place(tag).filter(|place| *place > 0) => {
            Condition::Place(place.saturating_sub(1))
        }
        [Token::Tag(tag)] if place(tag).is_none() => Condition::Holds(below(tag)),
        [Token::Tag(tag), Token::Sign(sign @ ("=" | "!=")), Token::Sign(text)]
            if place(tag).is_none()
                && let Some(text) = literal(text) =>
        {
            Condition::TextIs(below(tag), text, *sign == "=")
        }
        [Token::Tag(last), Token::Sign("()")] if last == "last" => Condition::Place(-1),
        [Token::Tag(last), Token::Sign("()"), Token::Tag(offset)]
            if last == "last"
                && let Some(offset) = place(offset).filter(|offset| *offset < 0) =>
        {
            Condition::Place(offset.saturating_sub(1))
        }
        _ => return unsupported("this condition in a path"),
    })
}
