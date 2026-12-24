//! Finds the `case` of a `match` statement that applies, as `CPython`'s compiled code does: names
//! are bound once a whole pattern matches, before its guard runs.

use super::{Ex, Frame, Interp, R, unsupported};
use crate::py::ast::{Case, CmpOp, Expr, Name, Pattern};
use crate::py::builtins::{isinstance, length};
use crate::py::datetime::Time;
use crate::py::identity::unhashable;
use crate::py::objects::Obj;
use crate::py::value::{ExcKind, Key, KeySet, TypeKind, Value, py_eq, str_repr};
use smallvec::SmallVec;

/// The names of a pattern with what it matched.
type Bound<'a> = SmallVec<[(&'a Name, Value); 3]>;
type Parts = SmallVec<[Value; 3]>;

/// What a pattern can take apart.
#[derive(PartialEq, Eq)]
enum Shape {
    Sequence,
    Mapping,
    Other,
}

/// Whether `value` matches, if that binds nothing and runs no code.
#[inline]
fn plain_match(pattern: &Pattern, value: &Value) -> Option<bool> {
    match pattern {
        Pattern::Any => Some(true),
        Pattern::Is(constant) => Some(value.is(constant)),
        Pattern::Value(Expr::Const(constant)) => match (value, constant) {
            (Value::Int(value), Value::Int(constant)) => Some(value == constant),
            (Value::Str(value), Value::Str(constant)) => Some(**value == **constant),
            (Value::Instance(_) | Value::Exc(_) | Value::Class(_), _) => None,
            _ => Some(py_eq(value, constant)),
        },
        Pattern::Or(parts) => {
            for part in parts {
                if plain_match(part, value)? {
                    return Some(true);
                }
            }
            Some(false)
        }
        _ => None,
    }
}

impl Interp {
    /// The position of the case that applies to `subject`, whose names are then bound.
    pub(in crate::py) fn matching_case(&mut self, subject: &Expr, cases: &[Case], f: &mut Frame) -> R<Option<usize>> {
        let subject = self.eval(subject, f)?;
        for (at, case) in cases.iter().enumerate() {
            let matched = match (plain_match(&case.pattern, &subject), &case.guard) {
                (Some(true), None) => true,
                (Some(false), _) => false,
                _ => {
                    self.set_line(case.line);
                    self.case_applies(case, &subject, f).map_err(|error| self.leave_line(case.spans, error))?
                }
            };
            if matched {
                return Ok(Some(at));
            }
        }
        Ok(None)
    }

    fn case_applies(&mut self, case: &Case, subject: &Value, f: &mut Frame) -> R<bool> {
        let mut bound = Bound::new();
        if !self.matches(&case.pattern, subject, &mut bound, f)? {
            return Ok(false);
        }
        for (name, value) in bound {
            self.store(name, value, f);
        }
        case.guard.as_ref().map_or(Ok(true), |guard| self.test(guard, f))
    }

    fn matches<'a>(&mut self, pattern: &'a Pattern, value: &Value, bound: &mut Bound<'a>, f: &mut Frame) -> R<bool> {
        if let Some(matched) = plain_match(pattern, value) {
            return Ok(matched);
        }
        match pattern {
            Pattern::Bind(inner, name) => {
                let matched = inner.as_ref().map_or(Ok(true), |inner| self.matches(inner, value, bound, f))?;
                if matched {
                    bound.push((name, value.clone()));
                }
                Ok(matched)
            }
            Pattern::Value(expected) => {
                let expected = self.eval(expected, f)?;
                self.compare(CmpOp::Eq, value, &expected)
            }
            Pattern::Or(parts) => {
                let outer = bound.len();
                for part in parts {
                    if self.matches(part, value, bound, f)? {
                        return Ok(true);
                    }
                    bound.truncate(outer);
                }
                Ok(false)
            }
            Pattern::Sequence(parts) => self.match_sequence(parts, value, bound, f),
            Pattern::Mapping(items, rest) => self.match_mapping(items, rest.as_ref(), value, bound, f),
            Pattern::Class(class, positional, keywords) => {
                let class = self.eval(class, f)?;
                let names = keywords.iter().map(|(name, _)| &**name);
                let Some(values) = self.class_parts(&class, value, positional.len(), names)? else {
                    return Ok(false);
                };
                self.match_all(positional.iter().chain(keywords.iter().map(|(_, part)| part)), &values, bound, f)
            }
            Pattern::Any | Pattern::Is(_) | Pattern::Star(_) => unsupported("invalid pattern"),
        }
    }

    fn match_all<'a>(
        &mut self,
        patterns: impl Iterator<Item = &'a Pattern>,
        values: &[Value],
        bound: &mut Bound<'a>,
        f: &mut Frame,
    ) -> R<bool> {
        for (pattern, value) in patterns.zip(values) {
            if !self.matches(pattern, value, bound, f)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn match_sequence<'a>(
        &mut self,
        patterns: &'a [Pattern],
        value: &Value,
        bound: &mut Bound<'a>,
        f: &mut Frame,
    ) -> R<bool> {
        if shape(value)? != Shape::Sequence {
            return Ok(false);
        }
        let star = patterns.iter().position(|pattern| matches!(pattern, Pattern::Star(_)));
        if star.is_none() || patterns.len() > 1 {
            let (len, least) = (length(self, value)?, patterns.len().saturating_sub(usize::from(star.is_some())));
            if len < least || star.is_none() && len > least {
                return Ok(false);
            }
        }
        let Some(star) = star else {
            return match value {
                Value::Tuple(items) => self.match_all(patterns.iter(), items, bound, f),
                Value::List(items) => {
                    let items: Parts = items.borrow().iter().cloned().collect();
                    self.match_all(patterns.iter(), &items, bound, f)
                }
                _ => {
                    let items = self.collect_values(value)?;
                    self.match_all(patterns.iter(), &items, bound, f)
                }
            };
        };
        let Some((head, [Pattern::Star(name), tail @ ..])) = patterns.split_at_checked(star) else {
            return unsupported("invalid sequence pattern");
        };
        let Some(name) = name else { return self.match_ends(head, tail, value, bound, f) };
        let mut items = self.collect_values(value)?;
        let suffix = items.split_off(items.len().saturating_sub(tail.len()));
        let middle = items.split_off(head.len().min(items.len()));
        if !self.match_all(head.iter(), &items, bound, f)? {
            return Ok(false);
        }
        bound.push((name, Value::list(middle)));
        self.match_all(tail.iter(), &suffix, bound, f)
    }

    /// Matches a sequence around `*_`, whose items are never looked at.
    fn match_ends<'a>(
        &mut self,
        head: &'a [Pattern],
        tail: &'a [Pattern],
        value: &Value,
        bound: &mut Bound<'a>,
        f: &mut Frame,
    ) -> R<bool> {
        let ends = head.iter().enumerate().map(|(at, pattern)| (at, 0, pattern));
        let ends = ends.chain(tail.iter().enumerate().map(|(at, pattern)| (at, tail.len(), pattern)));
        for (at, back, pattern) in ends {
            if matches!(pattern, Pattern::Any) {
                continue;
            }
            let at = if back == 0 { at } else { length(self, value)?.saturating_sub(back).saturating_add(at) };
            let item = match value {
                Value::Tuple(items) => items.get(at).cloned(),
                Value::List(items) => items.borrow().get(at).cloned(),
                _ => Some(self.get_item(value, &Value::Int(i64::try_from(at).unwrap_or(i64::MAX)))?),
            };
            let Some(item) = item else { return unsupported("a sequence that changes while it is matched") };
            if !self.matches(pattern, &item, bound, f)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn match_mapping<'a>(
        &mut self,
        items: &'a [(Expr, Pattern)],
        rest: Option<&'a Name>,
        value: &Value,
        bound: &mut Bound<'a>,
        f: &mut Frame,
    ) -> R<bool> {
        if shape(value)? != Shape::Mapping {
            return Ok(false);
        }
        let Value::Dict(dict) = value else { return unsupported("this mapping in a pattern") };
        if dict.borrow().map.len() < items.len() {
            return Ok(false);
        }
        let keys = items.iter().map(|(key, _)| self.eval(key, f)).collect::<R<Parts>>()?;
        // The parser has compared those that are constants.
        let mut seen = items.iter().any(|(key, _)| !matches!(key, Expr::Const(_))).then(KeySet::default);
        let mut values = Parts::new();
        for key in &keys {
            self.identify(key)?;
            if let Some(seen) = &mut seen
                && !seen.insert(Key::new(key.clone()).map_err(|_| {
                    let (owner, kind) = (key.type_name(), unhashable(key).type_name());
                    Self::type_error(format!("cannot use '{owner}' as a set element (unhashable type: '{kind}')"))
                })?)
            {
                let message = format!("mapping pattern checks duplicate key ({})", self.repr(key)?);
                return Err(Self::exc(ExcKind::ValueError, message));
            }
            let key = self.key_ref(key)?;
            let found = dict.borrow().map.get(&key).cloned();
            if super::take_user_eq() {
                return unsupported("a mapping pattern with keys that have an __eq__");
            }
            let Some(found) = found else { return Ok(false) };
            values.push(found);
        }
        if !self.match_all(items.iter().map(|(_, pattern)| pattern), &values, bound, f)? {
            return Ok(false);
        }
        if let Some(rest) = rest {
            let mut map = crate::py::value::Map::default();
            let used: Vec<Key> = keys.into_iter().map(|key| self.key(key)).collect::<R<_>>()?;
            for (key, value) in dict.borrow().map.iter().filter(|(key, _)| !used.contains(key)) {
                map.insert(key.clone(), value.clone());
            }
            bound.push((rest, Value::dict(map)));
        }
        Ok(true)
    }

    /// What the parts of a class pattern apply to: `positional` attributes that the class lists and
    /// those called `keywords`. `None` if `value` is no instance or lacks one of them.
    fn class_parts<'a>(
        &mut self,
        class: &Value,
        value: &Value,
        positional: usize,
        keywords: impl Iterator<Item = &'a str>,
    ) -> R<Option<Parts>> {
        let name = match class {
            Value::Type(TypeKind::Path) => "Path",
            Value::Type(TypeKind::PosixPath) => "PosixPath",
            Value::Type(TypeKind::Counter) => "Counter",
            Value::Type(kind) => kind.name(),
            Value::ExcType(kind) => kind.name(),
            Value::Class(class) => class.type_name,
            Value::Builtin(_) | Value::Obj(_) | Value::Method(_) | Value::Cell(_) | Value::Undef => {
                return unsupported(format!("class pattern with a {}", class.type_name()));
            }
            _ => return Err(Self::type_error("class pattern must refer to a class")),
        };
        if !isinstance(self, value, class)? {
            return Ok(None);
        }
        let mut parts = Parts::new();
        let listed = match class {
            Value::Class(class) if positional != 0 => class.lookup_special("__match_args__"),
            _ => None,
        };
        let listed = match &listed {
            None => &[],
            Some(Value::Tuple(names)) => &**names,
            Some(other) => {
                let kind = other.type_name();
                return Err(Self::type_error(format!("{name}.__match_args__ must be a tuple (got {kind})")));
            }
        };
        let own = positional != 0 && matches_itself(class);
        let allowed = if own { 1 } else { listed.len() };
        if allowed < positional {
            let plural = if allowed == 1 { "" } else { "s" };
            let message = format!("{name}() accepts {allowed} positional sub-pattern{plural} ({positional} given)");
            return Err(Self::type_error(message));
        }
        if own {
            parts.push(value.clone());
        }
        let mut attributes: SmallVec<[Result<&str, &str>; 4]> = SmallVec::new();
        attributes.extend(listed.iter().take(positional).map(|listed| match listed {
            Value::Str(name) => Ok(&**name),
            other => Err(other.type_name()),
        }));
        for name in keywords {
            attributes.push(Ok(name));
        }
        for (at, attribute) in attributes.iter().enumerate() {
            let attribute = attribute
                .map_err(|kind| Self::type_error(format!("__match_args__ elements must be strings (got {kind})")))?;
            if attributes.iter().take(at).any(|known| *known == Ok(attribute)) {
                let mut message = format!("{name}() got multiple sub-patterns for attribute ");
                str_repr(attribute, &mut message);
                return Err(Self::type_error(message));
            }
            let Some(part) = self.attribute_if_any(value, attribute)? else { return Ok(None) };
            parts.push(part);
        }
        Ok(Some(parts))
    }

    fn attribute_if_any(&mut self, value: &Value, name: &str) -> R<Option<Value>> {
        match self.get_attr(value, name) {
            // Others than instances are not known to have the method.
            Ok(Value::Method(_)) if !matches!(value, Value::Instance(_)) => {
                unsupported(format!("attribute {name} of {} in a pattern", value.type_name()))
            }
            Ok(part) => Ok(Some(part)),
            Err(Ex::Py(error)) if error.kind == ExcKind::AttributeError => {
                self.raised = super::Raised::Within;
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
}

/// Whether the one positional pattern of a builtin type applies to the object itself.
const fn matches_itself(class: &Value) -> bool {
    use TypeKind::{
        Bool, ByteArray, Bytes, Counter, DefaultDict, Dict, Float, FrozenSet, Int, List, OrderedDict, Set, Str, Tuple,
    };
    matches!(
        class,
        Value::Type(
            Bool | ByteArray
                | Bytes
                | Counter
                | DefaultDict
                | Dict
                | Float
                | FrozenSet
                | Int
                | List
                | OrderedDict
                | Set
                | Str
                | Tuple
        )
    )
}

fn shape(value: &Value) -> R<Shape> {
    Ok(match value {
        Value::List(_) | Value::Tuple(_) | Value::Range(_) => Shape::Sequence,
        Value::Dict(_) => Shape::Mapping,
        Value::Obj(object) => match &**object {
            Obj::Deque(_) | Obj::Parents(_) => Shape::Sequence,
            Obj::Path(_)
            | Obj::File(_)
            | Obj::Pattern(_)
            | Obj::Match(_)
            | Obj::Completed(_)
            | Obj::DictView(..)
            | Obj::Stream(_)
            | Obj::Partial(..)
            | Obj::ByteArray(_)
            | Obj::Namespace(_)
            | Obj::Time(Time::Moment(_) | Time::Date(_) | Time::Delta(_) | Time::Zone(_)) => Shape::Other,
            _ => return unsupported(format!("matching the parts of a {}", object.type_name())),
        },
        Value::Instance(instance) if super::super::abcs::matches_parts(&instance.class) => {
            return unsupported("matching the parts of a class of collections.abc");
        }
        _ => Shape::Other,
    })
}
