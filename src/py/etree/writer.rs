//! Writes elements as text, as `tostring` and `ElementTree.write` do, and indents them.

use super::super::builtins::{Kw, take_kw};
use super::super::interp::{Interp, R, unsupported};
use super::super::objects::Obj;
use super::super::value::Value;
use super::{Seeks, arguments, element, root, step};
use std::fmt::Write as _;
use std::rc::Rc;

/// The prefixes that well-known namespaces get.
const PREFIXES: &[(&str, &str)] = &[
    ("http://www.w3.org/XML/1998/namespace", "xml"),
    ("http://www.w3.org/1999/xhtml", "html"),
    ("http://www.w3.org/1999/02/22-rdf-syntax-ns#", "rdf"),
    ("http://schemas.xmlsoap.org/wsdl/", "wsdl"),
    ("http://www.w3.org/2001/XMLSchema", "xs"),
    ("http://www.w3.org/2001/XMLSchema-instance", "xsi"),
    ("http://purl.org/dc/elements/1.1/", "dc"),
];

/// How to write a tree.
struct Options {
    encoding: String,
    declared: bool,
    short: bool,
}

impl Options {
    /// Takes them out of the arguments: the encoding, whether there is a declaration, and whether
    /// elements without content are one tag.
    fn new(encoding: Option<Value>, declaration: Option<Value>, kw: &mut Kw) -> R<Self> {
        let encoding = match encoding.or_else(|| take_kw(kw, "encoding")) {
            None | Some(Value::None) => "us-ascii".to_string(),
            Some(Value::Str(encoding)) => encoding.to_string(),
            Some(_) => return unsupported("an encoding that is not a string"),
        };
        let method = take_kw(kw, "method");
        let usual = method.is_none_or(|method| matches!(&method, Value::Str(method) if **method == *"xml"));
        if !usual || !matches!(encoding.to_ascii_lowercase().as_str(), "unicode" | "us-ascii" | "utf-8") {
            return unsupported("this way to write elements");
        }
        let declared = declaration.or_else(|| take_kw(kw, "xml_declaration")).is_some_and(|value| value.truthy());
        let short = take_kw(kw, "short_empty_elements").is_none_or(|short| short.truthy());
        Ok(Self { encoding, declared, short })
    }

    fn is_text(&self) -> bool {
        self.encoding.eq_ignore_ascii_case("unicode")
    }

    /// The text of a tree. `given` is the encoding that a declaration names instead of `unicode`.
    fn text(&self, root: &Rc<Obj>, given: &str) -> R<String> {
        let mut out = String::new();
        if self.declared {
            let encoding = if self.is_text() { given } else { &self.encoding };
            let _ = writeln!(out, "<?xml version='1.0' encoding='{encoding}'?>");
        }
        let names = Names::new(root)?;
        let mut spaces: Vec<&(String, String)> = names.0.iter().filter(|(_, prefix)| prefix != "xml").collect();
        spaces.sort_by(|a, b| a.1.cmp(&b.1));
        let mut declarations = String::new();
        for (space, prefix) in spaces {
            let _ = write!(declarations, " xmlns:{prefix}=\"{}\"", escaped(space, true));
        }
        names.write(&mut out, root, &declarations, self.short)?;
        Ok(out)
    }

    fn encoded(&self, text: String) -> Vec<u8> {
        if !self.encoding.eq_ignore_ascii_case("us-ascii") || text.is_ascii() {
            return text.into_bytes();
        }
        let mut out = String::with_capacity(text.len());
        for c in text.chars() {
            if c.is_ascii() {
                out.push(c);
            } else {
                let _ = write!(out, "&#{};", u32::from(c));
            }
        }
        out.into_bytes()
    }
}

/// The prefix of each namespace in a tree.
struct Names(Vec<(String, String)>);

impl Names {
    fn new(root: &Rc<Obj>) -> R<Self> {
        let mut names = Self(Vec::new());
        let (mut start, mut inside) = (Some(root.clone()), Vec::new());
        while let Some(Value::Obj(object)) = step(&Seeks::Tag(None), &mut start, &mut inside) {
            let Some(element) = element(&object) else { continue };
            names.add(&element.tag.borrow())?;
            if let Value::Dict(attributes) = element.attrib() {
                attributes.borrow().map.keys().try_for_each(|key| names.add(&key.0))?;
            }
        }
        Ok(names)
    }

    fn add(&mut self, name: &Value) -> R<()> {
        let Value::Str(name) = name else { return unsupported("a name that is not a string") };
        let Some((space, _)) = split(name) else { return Ok(()) };
        if self.0.iter().any(|(known, _)| known == space) {
            return Ok(());
        }
        let usual = PREFIXES.iter().find(|(known, _)| *known == space).map(|(_, prefix)| (*prefix).to_string());
        let declared = self.0.iter().filter(|(_, prefix)| prefix != "xml").count();
        self.0.push((space.to_string(), usual.unwrap_or_else(|| format!("ns{declared}"))));
        Ok(())
    }

    fn push(&self, out: &mut String, name: &str) {
        let Some((space, local)) = split(name) else {
            out.push_str(name);
            return;
        };
        for (_, prefix) in self.0.iter().filter(|(known, _)| known == space) {
            out.push_str(prefix);
            out.push(':');
        }
        out.push_str(local);
    }

    fn write(&self, out: &mut String, object: &Rc<Obj>, declarations: &str, short: bool) -> R<()> {
        let Some(element) = element(object) else { return unsupported("a child that is no element") };
        let tag = element.tag.borrow();
        let Value::Str(tag) = &*tag else { return unsupported("a tag that is not a string") };
        out.push('<');
        self.push(out, tag);
        out.push_str(declarations);
        if let Value::Dict(attributes) = element.attrib() {
            for (key, value) in &attributes.borrow().map {
                let (Value::Str(key), Value::Str(value)) = (&key.0, value) else {
                    return unsupported("an attribute that is not a string");
                };
                out.push(' ');
                self.push(out, key);
                let _ = write!(out, "=\"{}\"", escaped(value, true));
            }
        }
        let text = element.text.borrow();
        let children = element.children.borrow().clone();
        if text.truthy() || !children.is_empty() || !short {
            out.push('>');
            push_text(out, &text)?;
            children.iter().try_for_each(|child| self.write(out, child, "", short))?;
            out.push_str("</");
            self.push(out, tag);
            out.push('>');
        } else {
            out.push_str(" />");
        }
        push_text(out, &element.tail.borrow())
    }
}

/// The namespace and the rest of a name.
fn split(name: &str) -> Option<(&str, &str)> {
    name.strip_prefix('{')?.rsplit_once('}')
}

fn push_text(out: &mut String, text: &Value) -> R<()> {
    match text {
        Value::None => {}
        Value::Str(text) => out.push_str(&escaped(text, false)),
        _ => return unsupported("a text that is not a string"),
    }
    Ok(())
}

fn escaped(text: &str, attribute: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            '\r' if attribute => out.push_str("&#13;"),
            '\n' if attribute => out.push_str("&#10;"),
            '\t' if attribute => out.push_str("&#09;"),
            _ => out.push(c),
        }
    }
    out
}

/// `tostring(element, encoding)`.
pub fn tostring(args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let mut args = args.into_iter();
    let given = args.next().or_else(|| take_kw(&mut kw, "element"));
    let options = Options::new(args.next(), None, &mut kw)?;
    let [] = arguments("tostring", [], args.collect(), kw)?;
    let text = options.text(&root(given)?, "utf-8")?;
    Ok(if options.is_text() { Value::string(text) } else { Value::bytes(options.encoded(text)) })
}

/// `tree.write(path, encoding, xml_declaration)`.
pub fn write(interp: &mut Interp, tree: &Rc<Obj>, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let mut args = args.into_iter();
    let Some(path) = args.next().or_else(|| take_kw(&mut kw, "file_or_filename")) else {
        return unsupported("ElementTree.write() without a file");
    };
    let path = super::super::fs::fspath(&path)?;
    let options = Options::new(args.next(), args.next(), &mut kw)?;
    let [] = arguments("write", [], args.collect(), kw)?;
    let data = options.encoded(options.text(tree, "utf-8")?);
    interp.commit_after(|| std::fs::write(&path, data).map_err(|error| Interp::os_error(&error, &path)))?;
    Ok(Value::None)
}

/// `indent(tree, space="  ", level=0)`.
pub fn indent(args: Vec<Value>, kw: Kw) -> R<Value> {
    let [tree, space, level] = arguments("indent", ["tree", "space", "level"], args, kw)?;
    let space = match space {
        None => "  ".to_string(),
        Some(Value::Str(space)) => space.to_string(),
        Some(_) => return unsupported("an indentation that is not a string"),
    };
    let level = match level {
        None => 0,
        Some(Value::Int(level)) if let Ok(level) = usize::try_from(level) => level,
        Some(_) => return unsupported("this level of indentation"),
    };
    indent_children(&root(tree)?, &space, level);
    Ok(Value::None)
}

fn indent_children(object: &Rc<Obj>, space: &str, level: usize) {
    let Some(parent) = element(object) else { return };
    let children = parent.children.borrow().clone();
    let blank = |value: &Value| match value {
        Value::Str(text) => text.trim_matches([' ', '\t', '\n', '\r']).is_empty(),
        other => !other.truthy(),
    };
    let line = |level: usize| Value::string(format!("\n{}", space.repeat(level)));
    if children.is_empty() {
        return;
    }
    let inner = level.saturating_add(1);
    if blank(&parent.text.borrow()) {
        parent.text.replace(line(inner));
    }
    for (index, child) in children.iter().enumerate() {
        indent_children(child, space, inner);
        let Some(child) = element(child) else { continue };
        let last = index.saturating_add(1) == children.len();
        if blank(&child.tail.borrow()) {
            child.tail.replace(line(if last { level } else { inner }));
        }
    }
}
