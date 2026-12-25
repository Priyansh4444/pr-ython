//! Reads a document into elements. It accepts only what `expat` does; whatever is not certain to
//! be a valid document goes to `CPython`.

use super::super::interp::{Ex, R, unsupported};
use super::super::objects::Obj;
use super::super::value::{ExcKind, ExcObj, Hasher64, Value};
use super::{Attributes, Element, element};
use std::collections::HashMap;
use std::rc::Rc;

const XML: &str = "http://www.w3.org/XML/1998/namespace";

fn invalid<T>() -> R<T> {
    unsupported("a document that is not well-formed")
}

/// What `expat` reports after which characters of a document, with its number for it.
fn error(text: &str, message: &str, code: i64) -> Ex {
    let line = text.matches('\n').count().saturating_add(1);
    let column = text.rsplit('\n').next().unwrap_or_default().chars().count();
    let number = |value: usize| Value::Int(i64::try_from(value).unwrap_or(i64::MAX));
    let message = Value::string(format!("{message}: line {line}, column {column}"));
    let mut error = ExcObj::new(ExcKind::ParseError, vec![message], true);
    error.attrs = vec![("code", Value::Int(code)), ("position", Value::tuple(vec![number(line), number(column)]))];
    Ex::Py(Rc::new(error))
}

struct Parser<'a> {
    /// The whole document, if places in it are those of the source.
    text: Option<&'a str>,
    rest: &'a str,
    /// The namespaces declared so far, by the prefix.
    spaces: Vec<(&'a str, String)>,
    /// The tags of these names, while no element declares other namespaces.
    tags: HashMap<&'a str, Value, Hasher64>,
    /// The elements that are open: their names, how many namespaces there were before, and the last
    /// child of each.
    open: Vec<Open<'a>>,
    /// The characters since the last tag.
    data: String,
}

struct Open<'a> {
    name: &'a str,
    spaces: usize,
    object: Rc<Obj>,
    last: Option<Rc<Obj>>,
}

/// The root of a document in a string or in bytes.
pub fn parse(source: &Value) -> R<Rc<Obj>> {
    match source {
        Value::Str(text) => document(text),
        source => {
            let Some(bytes) = super::super::bytearray::bytes_of(source) else {
                return unsupported("a document that is neither a string nor bytes");
            };
            let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
            let Ok(text) = simdutf8::basic::from_utf8(bytes) else { return unsupported("an encoding of a document") };
            document(text)
        }
    }
}

/// What follows the declaration, which has to name an encoding that a string can be read in.
fn after_declaration(text: &str) -> R<&str> {
    if !text.starts_with("<?xml ") {
        return Ok(text);
    }
    let Some((declaration, after)) = text.split_once("?>") else { return unsupported("a declaration") };
    let plain = declaration.replace('\'', "\"").to_ascii_lowercase();
    let known = !plain.contains("encoding")
        || ["utf-8", "us-ascii", "ascii"].iter().any(|name| plain.contains(&format!("encoding=\"{name}\"")));
    if !known || !plain.starts_with("<?xml version=\"1.0\"") || plain.contains("ascii") && !text.is_ascii() {
        return unsupported("the declaration of a document");
    }
    Ok(after)
}

fn document(text: &str) -> R<Rc<Obj>> {
    let mut rest = after_declaration(text)?;
    let converted;
    let mut whole = Some(text);
    if rest.contains('\r') {
        converted = rest.replace("\r\n", "\n").replace('\r', "\n");
        // An error would have another place in it.
        (whole, rest) = (None, &converted);
    }
    if rest.bytes().any(|b| b < 0x20 && !matches!(b, b'\t' | b'\n')) || rest.contains(['\u{fffe}', '\u{ffff}']) {
        return invalid();
    }
    let mut parser = Parser {
        text: whole,
        rest,
        spaces: Vec::new(),
        tags: HashMap::default(),
        open: Vec::new(),
        data: String::new(),
    };
    parser.outside(true)?;
    if !parser.rest.is_empty() && !parser.rest.starts_with('<') {
        return invalid();
    }
    let root = parser.element()?;
    parser.outside(false)?;
    if parser.rest.is_empty() { Ok(root) } else { parser.error("junk after document element", 9) }
}

const fn is_space(byte: char) -> bool {
    matches!(byte, ' ' | '\t' | '\n')
}

impl<'a> Parser<'a> {
    /// Reports an error at what is read next.
    fn error<T>(&self, message: &str, code: i64) -> R<T> {
        let before = self.text.and_then(|text| text.strip_suffix(self.rest));
        before.map_or_else(invalid, |before| Err(error(before, message, code)))
    }

    fn eat(&mut self, text: &str) -> bool {
        self.rest.strip_prefix(text).map(|rest| self.rest = rest).is_some()
    }

    /// The text before `end`, which it skips.
    fn until(&mut self, end: &str) -> R<&'a str> {
        let Some((before, after)) = self.rest.split_once(end) else { return invalid() };
        self.rest = after;
        Ok(before)
    }

    fn skip_space(&mut self) {
        self.rest = self.rest.trim_start_matches(is_space);
    }

    /// What stands before and after the root: comments, instructions and a document type.
    fn outside(&mut self, before: bool) -> R<()> {
        let mut typed = !before;
        loop {
            self.skip_space();
            if self.comment_or_instruction()? {
                continue;
            }
            if typed || !self.eat("<!DOCTYPE ") {
                return Ok(());
            }
            typed = true;
            // One that declares anything could define entities and attributes.
            if self.until(">")?.contains(['[', '<']) {
                return unsupported("a document type with declarations");
            }
        }
    }

    fn comment_or_instruction(&mut self) -> R<bool> {
        if self.eat("<!--") {
            let comment = self.until("--")?;
            return if self.eat(">") && !comment.ends_with('-') { Ok(true) } else { invalid() };
        }
        if !self.rest.starts_with("<?") {
            return Ok(false);
        }
        self.eat("<?");
        let instruction = self.until("?>")?;
        let target = instruction.split(is_space).next().unwrap_or_default();
        if is_name(target) && !target.eq_ignore_ascii_case("xml") { Ok(true) } else { invalid() }
    }

    fn name(&mut self) -> R<&'a str> {
        let end = self.rest.find(|c: char| is_space(c) || matches!(c, '=' | '>' | '/' | '<')).unwrap_or(0);
        let Some((name, rest)) = self.rest.split_at_checked(end).filter(|(name, _)| is_name(name)) else {
            return invalid();
        };
        self.rest = rest;
        Ok(name)
    }

    /// The root and everything in it.
    fn element(&mut self) -> R<Rc<Obj>> {
        loop {
            if self.eat("<![CDATA[") {
                if self.open.is_empty() {
                    return invalid();
                }
                let data = self.until("]]>")?;
                self.data.push_str(data);
            } else if self.eat("</") {
                self.flush();
                let start = self.rest;
                let name = self.name()?;
                let Some(open) = self.open.pop_if(|open| open.name == name) else {
                    self.rest = start;
                    let closed = start.split_once('>').is_some_and(|(tag, _)| tag.trim_end_matches(is_space) == name);
                    return if closed { self.error("mismatched tag", 7) } else { invalid() };
                };
                self.skip_space();
                if !self.eat(">") {
                    return invalid();
                }
                if let Some(root) = self.close(open) {
                    return Ok(root);
                }
            } else if self.comment_or_instruction()? {
                // The text around it is one.
            } else if self.eat("<") {
                self.flush();
                if let Some(root) = self.start()? {
                    return Ok(root);
                }
            } else {
                self.characters()?;
            }
        }
    }

    /// Text up to the next tag.
    fn characters(&mut self) -> R<()> {
        let Some(end) = memchr::memchr(b'<', self.rest.as_bytes()) else {
            if self.rest.contains(['&', ']']) || self.text.is_none() {
                return invalid();
            }
            self.rest = "";
            return self.error("no element found", 3);
        };
        let Some((mut text, rest)) = self.rest.split_at_checked(end) else { return invalid() };
        if text.contains("]]>") {
            return invalid();
        }
        self.rest = rest;
        while let Some((before, after)) = text.split_once('&') {
            self.data.push_str(before);
            let (character, after) = reference(after)?;
            self.data.push(character);
            text = after;
        }
        self.data.push_str(text);
        Ok(())
    }

    /// Gives the text since the last tag to the element that it belongs to.
    fn flush(&mut self) {
        if self.data.is_empty() {
            return;
        }
        if let Some(open) = self.open.last()
            && let Some(owner) = element(open.last.as_ref().unwrap_or(&open.object))
        {
            let place = if open.last.is_some() { &owner.tail } else { &owner.text };
            place.replace(Value::str(&self.data));
        }
        self.data.clear();
    }

    /// Leaves an element, and gives it if it is the root.
    fn close(&mut self, open: Open<'a>) -> Option<Rc<Obj>> {
        if open.spaces != self.spaces.len() {
            self.spaces.truncate(open.spaces);
            self.tags.clear();
        }
        let Some(parent) = self.open.last_mut() else { return Some(open.object) };
        if let Some(parent) = element(&parent.object) {
            parent.children.borrow_mut().push(open.object.clone());
        }
        parent.last = Some(open.object);
        None
    }

    /// A tag that starts an element, after its bracket. Gives the root if it is empty.
    fn start(&mut self) -> R<Option<Rc<Obj>>> {
        let name = self.name()?;
        let outside = self.spaces.len();
        let mut attributes: Vec<(&'a str, String)> = Vec::new();
        let empty = loop {
            let spaced = self.rest.starts_with(is_space);
            self.skip_space();
            if self.eat("/>") {
                break true;
            }
            if self.eat(">") {
                break false;
            }
            if !spaced {
                return invalid();
            }
            let key = self.name()?;
            self.skip_space();
            if !self.eat("=") {
                return invalid();
            }
            self.skip_space();
            let quote = if self.eat("\"") { "\"" } else { "'" };
            if quote == "'" && !self.eat(quote) {
                return invalid();
            }
            let value = attribute(self.until(quote)?)?;
            let declared = if key == "xmlns" { Some("") } else { key.strip_prefix("xmlns:") };
            if let Some(prefix) = declared {
                if prefix == "xml" || prefix == "xmlns" || value.is_empty() && !prefix.is_empty() {
                    return unsupported("a declaration of this namespace");
                }
                self.spaces.push((prefix, value));
            } else {
                attributes.push((key, value));
            }
        };
        if outside != self.spaces.len() {
            self.tags.clear();
        }
        let tag = if let Some(tag) = self.tags.get(name) {
            tag.clone()
        } else {
            let tag = Value::string(self.full_name(name, true)?);
            self.tags.insert(name, tag.clone());
            tag
        };
        let mut all: Vec<(Value, Value)> = Vec::with_capacity(attributes.len());
        for (key, value) in attributes {
            let key = self.full_name(key, false)?;
            if all.iter().any(|(other, _)| matches!(other, Value::Str(other) if **other == *key)) {
                return invalid();
            }
            all.push((Value::string(key), Value::string(value)));
        }
        let object = Element::new(tag, Attributes::Parsed(all)).object();
        let open = Open { name, spaces: outside, object, last: None };
        if empty {
            return Ok(self.close(open));
        }
        self.open.push(open);
        Ok(None)
    }

    /// A name with its namespace, which a tag without a prefix has too.
    fn full_name(&self, name: &str, tag: bool) -> R<String> {
        let (prefix, local) = name.split_once(':').unwrap_or(("", name));
        if local.contains(':') || local.is_empty() || name.starts_with(':') {
            return invalid();
        }
        if prefix.is_empty() && !tag {
            return Ok(name.to_string());
        }
        if prefix == "xml" {
            return Ok(format!("{{{XML}}}{local}"));
        }
        match self.spaces.iter().rev().find(|(declared, _)| *declared == prefix) {
            Some((_, space)) if !space.is_empty() => Ok(format!("{{{space}}}{local}")),
            None if !prefix.is_empty() => invalid(),
            _ => Ok(local.to_string()),
        }
    }
}

/// Whether this is a name, as far as that is certain.
fn is_name(name: &str) -> bool {
    let mut characters = name.chars();
    let first = |c: char| c.is_ascii_alphabetic() || matches!(c, '_' | ':') || !c.is_ascii() && c.is_alphabetic();
    characters.next().is_some_and(first) && characters.all(|c| first(c) || c.is_ascii_digit() || matches!(c, '-' | '.'))
}

/// The value of an attribute, given what is between its quotes.
fn attribute(mut text: &str) -> R<String> {
    if text.contains('<') {
        return invalid();
    }
    let mut value = String::with_capacity(text.len());
    let push = |value: &mut String, text: &str| {
        value.extend(text.chars().map(|c| if is_space(c) { ' ' } else { c }));
    };
    while let Some((before, after)) = text.split_once('&') {
        push(&mut value, before);
        let (character, after) = reference(after)?;
        value.push(character);
        text = after;
    }
    push(&mut value, text);
    Ok(value)
}

/// The character that a reference stands for, given what comes after its ampersand.
fn reference(text: &str) -> R<(char, &str)> {
    let Some((name, rest)) = text.split_once(';') else { return invalid() };
    let number = |digits: &str, radix| {
        let plain = !digits.is_empty() && digits.chars().all(|c| c.is_digit(radix));
        u32::from_str_radix(digits, radix).ok().filter(|_| plain).and_then(char::from_u32)
    };
    let character = match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => match name.strip_prefix('#') {
            Some(digits) if let Some(digits) = digits.strip_prefix('x') => number(digits, 16),
            Some(digits) => number(digits, 10),
            None => None,
        },
    };
    let allowed = |c: &char| *c >= ' ' && !matches!(c, '\u{fffe}' | '\u{ffff}') || matches!(c, '\t' | '\n' | '\r');
    character.filter(allowed).map_or_else(invalid, |character| Ok((character, rest)))
}
