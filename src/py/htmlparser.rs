//! `html.parser`: a port of `CPython`'s `HTMLParser`, which walks markup in Python and spends
//! most of its time in regular expressions and per-character interpreter work. Scanning here is
//! native; handlers stay ordinary methods so a subclass still sees every event.

use super::attrs::intern;
use super::builtins::{Kw, take_kw};
use super::html::{entity, unescape};
use super::interp::{Ex, Interp, R, unsupported};
use super::named::Layout;
use super::shared::Text;
use super::value::{ClassObj, ExcKind, Instance, Value};
use memchr::{memchr, memchr2};
use std::cell::RefCell;
use std::rc::Rc;

const CDATA: &[&str] = &["script", "style", "xmp", "iframe", "noembed", "noframes"];
const RCDATA: &[&str] = &["textarea", "title"];

thread_local! {
    static CLASS: RefCell<Option<Rc<ClassObj>>> = const { RefCell::new(None) };
}

/// `html.parser.HTMLParser`.
pub fn class() -> Value {
    Value::Class(parser_class())
}

fn parser_class() -> Rc<ClassObj> {
    CLASS.with_borrow_mut(|slot| {
        if let Some(class) = slot {
            return class.clone();
        }
        let mut dict = super::attrs::AttrMap::default();
        dict.insert(
            &intern("__doc__"),
            Value::str("Find tags and other markup and call handler functions."),
        );
        dict.insert(&intern("CDATA_CONTENT_ELEMENTS"), Value::tuple(CDATA.iter().copied().map(Value::str).collect()));
        dict.insert(&intern("RCDATA_CONTENT_ELEMENTS"), Value::tuple(RCDATA.iter().copied().map(Value::str).collect()));
        for (name, builtin) in METHODS {
            dict.insert(&intern(name), Value::Builtin(builtin));
        }
        let name = intern("HTMLParser");
        let class = Rc::new(ClassObj::new(name.clone(), "html.parser", Some(name), Vec::new(), dict, Layout::Object));
        super::classes::own_methods(&class);
        *slot = Some(class.clone());
        class
    })
}

#[rustfmt::skip]
const METHODS: &[(&str, &&str)] = &[
    ("__init__", &"html.parser.__init__"),
    ("reset", &"html.parser.reset"),
    ("feed", &"html.parser.feed"),
    ("close", &"html.parser.close"),
    ("get_starttag_text", &"html.parser.get_starttag_text"),
    ("set_cdata_mode", &"html.parser.set_cdata_mode"),
    ("clear_cdata_mode", &"html.parser.clear_cdata_mode"),
    ("_set_support_cdata", &"html.parser._set_support_cdata"),
    ("goahead", &"html.parser.goahead"),
    ("parse_html_declaration", &"html.parser.parse_html_declaration"),
    ("parse_comment", &"html.parser.parse_comment"),
    ("parse_bogus_comment", &"html.parser.parse_bogus_comment"),
    ("parse_pi", &"html.parser.parse_pi"),
    ("parse_starttag", &"html.parser.parse_starttag"),
    ("check_for_whole_start_tag", &"html.parser.check_for_whole_start_tag"),
    ("parse_endtag", &"html.parser.parse_endtag"),
    ("handle_startendtag", &"html.parser.handle_startendtag"),
    ("handle_starttag", &"html.parser.handle_starttag"),
    ("handle_endtag", &"html.parser.handle_endtag"),
    ("handle_charref", &"html.parser.handle_charref"),
    ("handle_entityref", &"html.parser.handle_entityref"),
    ("handle_data", &"html.parser.handle_data"),
    ("handle_comment", &"html.parser.handle_comment"),
    ("handle_decl", &"html.parser.handle_decl"),
    ("handle_pi", &"html.parser.handle_pi"),
    ("unknown_decl", &"html.parser.unknown_decl"),
    ("getpos", &"html.parser.getpos"),
    ("updatepos", &"html.parser.updatepos"),
];

/// A method of `HTMLParser`, with the receiver first.
pub fn function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let mut args = args.into_iter();
    let Some(receiver) = args.next() else { return unsupported(format!("html.parser.{name} without a receiver")) };
    let rest: Vec<Value> = args.collect();
    let rest = rest.as_slice();
    match name {
        "__init__" => init(interp, &receiver, rest, kw),
        "reset" => reset(interp, &receiver, rest, &kw),
        "feed" => feed(interp, &receiver, rest, &kw),
        "close" => close(interp, &receiver, rest, &kw),
        "get_starttag_text" => get_starttag_text(&receiver, rest, &kw),
        "set_cdata_mode" => set_cdata_mode(&receiver, rest, &mut kw),
        "clear_cdata_mode" => clear_cdata_mode(&receiver, rest, &kw),
        "_set_support_cdata" => set_support_cdata(&receiver, rest, &mut kw),
        "goahead" => goahead_method(interp, &receiver, rest, &kw),
        "parse_html_declaration" => parse_index(interp, &receiver, rest, &kw, parse_html_declaration),
        "parse_comment" => parse_comment_method(interp, &receiver, rest, &mut kw),
        "parse_bogus_comment" => parse_bogus_method(interp, &receiver, rest, &mut kw),
        "parse_pi" => parse_index(interp, &receiver, rest, &kw, parse_pi),
        "parse_starttag" => parse_index(interp, &receiver, rest, &kw, parse_starttag),
        "check_for_whole_start_tag" => parse_index(interp, &receiver, rest, &kw, check_for_whole_start_tag),
        "parse_endtag" => parse_index(interp, &receiver, rest, &kw, parse_endtag),
        "handle_startendtag" => handle_startendtag(interp, &receiver, rest, &kw),
        "handle_starttag" | "handle_endtag" | "handle_charref" | "handle_entityref" | "handle_data" | "handle_comment"
        | "handle_decl" | "handle_pi" | "unknown_decl" => Ok(Value::None),
        "getpos" => getpos(&receiver, rest, &kw),
        "updatepos" => updatepos_method(&receiver, rest, &kw),
        _ => unsupported(format!("html.parser.{name}")),
    }
}

fn instance(receiver: &Value) -> R<&Rc<Instance>> {
    match receiver {
        Value::Instance(inst) if inst.class.lookup("feed").is_some() => Ok(inst),
        _ => unsupported("a method of HTMLParser on this object"),
    }
}

fn attr(inst: &Instance, name: &str) -> R<Value> {
    inst.dict.borrow().get(name).cloned().ok_or_else(|| {
        Interp::exc(ExcKind::AttributeError, format!("'HTMLParser' object has no attribute '{name}'"))
    })
}

fn set_attr(inst: &Instance, name: &str, value: Value) {
    inst.dict.borrow_mut().insert(&intern(name), value);
}

fn raw_text(inst: &Instance) -> R<Text> {
    match attr(inst, "rawdata")? {
        Value::Str(text) => Ok(text),
        other => unsupported(format!("html.parser.rawdata that is {}", other.type_name())),
    }
}

fn char_len(text: &str) -> usize {
    if text.is_ascii() { text.len() } else { text.chars().count() }
}

/// Appends to `rawdata` in place when this parser is the only owner of the buffer.
fn append_raw(inst: &Instance, more: &str) -> R<()> {
    let mut raw = raw_text(inst)?;
    set_attr(inst, "rawdata", Value::str(""));
    if !raw.extend(more) {
        let mut owned = raw.to_string();
        owned.push_str(more);
        raw = Text::from(owned);
    }
    set_attr(inst, "rawdata", Value::Str(raw));
    Ok(())
}

fn bool_attr(inst: &Instance, name: &str) -> R<bool> {
    Ok(attr(inst, name)?.truthy())
}

fn int_attr(inst: &Instance, name: &str) -> R<i64> {
    match attr(inst, name)? {
        Value::Int(n) => Ok(n),
        Value::Bool(b) => Ok(i64::from(b)),
        other => unsupported(format!("html.parser.{name} that is {}", other.type_name())),
    }
}

fn type_error(message: impl Into<String>) -> Ex {
    Interp::exc(ExcKind::TypeError, message)
}

fn unexpected_kw(kw: &Kw, method: &str) -> R<()> {
    if let Some((name, _)) = kw.first() {
        return Err(type_error(format!("HTMLParser.{method}() got an unexpected keyword argument '{name}'")));
    }
    Ok(())
}

fn init(interp: &mut Interp, receiver: &Value, args: &[Value], mut kw: Kw) -> R<Value> {
    let inst = instance(receiver)?;
    if !args.is_empty() {
        let given = args.len().saturating_add(1);
        return Err(type_error(format!("HTMLParser.__init__() takes 1 positional argument but {given} were given")));
    }
    let convert = take_kw(&mut kw, "convert_charrefs").unwrap_or(Value::Bool(true));
    let scripting = take_kw(&mut kw, "scripting").unwrap_or(Value::Bool(false));
    unexpected_kw(&kw, "__init__")?;
    set_attr(inst, "convert_charrefs", convert);
    set_attr(inst, "scripting", scripting);
    reset(interp, receiver, &[], &Kw::new())?;
    Ok(Value::None)
}

fn reset(_interp: &mut Interp, receiver: &Value, args: &[Value], kw: &Kw) -> R<Value> {
    unexpected_kw(kw, "reset")?;
    if !args.is_empty() {
        return Err(type_error("HTMLParser.reset() takes 1 positional argument but more were given"));
    }
    let inst = instance(receiver)?;
    set_attr(inst, "rawdata", Value::str(""));
    set_attr(inst, "lasttag", Value::str("???"));
    set_attr(inst, "cdata_elem", Value::None);
    set_attr(inst, "_support_cdata", Value::Bool(true));
    set_attr(inst, "_escapable", Value::Bool(true));
    set_attr(inst, "_pending", Value::list(Vec::new()));
    set_attr(inst, "_pending_len", Value::Int(0));
    set_attr(inst, "_parse_threshold", Value::Int(1));
    set_attr(inst, "lineno", Value::Int(1));
    set_attr(inst, "offset", Value::Int(0));
    set_attr(inst, "_HTMLParser__starttag_text", Value::None);
    Ok(Value::None)
}

fn feed(interp: &mut Interp, receiver: &Value, args: &[Value], kw: &Kw) -> R<Value> {
    unexpected_kw(kw, "feed")?;
    let [data] = args else {
        return if args.is_empty() {
            Err(type_error("HTMLParser.feed() missing 1 required positional argument: 'data'"))
        } else {
            Err(type_error(format!(
                "HTMLParser.feed() takes 2 positional arguments but {} were given",
                args.len().saturating_add(1)
            )))
        };
    };
    let inst = instance(receiver)?;
    let len = i64::try_from(super::builtins::length(interp, data)?).unwrap_or(i64::MAX);
    let pending_len = int_attr(inst, "_pending_len")?.saturating_add(len);
    set_attr(inst, "_pending_len", Value::Int(pending_len));
    let threshold = int_attr(inst, "_parse_threshold")?;
    if pending_len < threshold {
        let Value::List(pending) = attr(inst, "_pending")? else { return unsupported("html.parser pending buffer") };
        pending.borrow_mut().push(data.clone());
        return Ok(Value::None);
    }
    let Value::List(pending) = attr(inst, "_pending")? else { return unsupported("html.parser pending buffer") };
    if pending.borrow().is_empty() {
        let Value::Str(chunk) = data else {
            return Err(type_error(format!("can only concatenate str (not \"{}\") to str", data.type_name())));
        };
        append_raw(inst, chunk)?;
    } else {
        pending.borrow_mut().push(data.clone());
        let held: Vec<Value> = pending.borrow().clone();
        let mut joined = String::new();
        for item in &held {
            let Value::Str(text) = item else {
                return Err(type_error(format!("sequence item: expected str instance, {} found", item.type_name())));
            };
            joined.push_str(text);
        }
        pending.borrow_mut().clear();
        append_raw(inst, &joined)?;
    }
    set_attr(inst, "_pending_len", Value::Int(0));
    let before = char_len(&raw_text(inst)?);
    goahead(interp, receiver, false)?;
    let after = char_len(&raw_text(inst)?);
    set_attr(inst, "_parse_threshold", Value::Int(if after < before { 1 } else { i64::try_from(after).unwrap_or(i64::MAX) }));
    Ok(Value::None)
}

fn close(interp: &mut Interp, receiver: &Value, args: &[Value], kw: &Kw) -> R<Value> {
    unexpected_kw(kw, "close")?;
    if !args.is_empty() {
        return Err(type_error(format!(
            "HTMLParser.close() takes 1 positional argument but {} were given",
            args.len().saturating_add(1)
        )));
    }
    let inst = instance(receiver)?;
    let Value::List(pending) = attr(inst, "_pending")? else { return unsupported("html.parser pending buffer") };
    if !pending.borrow().is_empty() {
        let held: Vec<Value> = pending.borrow().clone();
        let mut joined = String::new();
        for item in &held {
            let Value::Str(text) = item else {
                return Err(type_error(format!("sequence item: expected str instance, {} found", item.type_name())));
            };
            joined.push_str(text);
        }
        pending.borrow_mut().clear();
        set_attr(inst, "_pending_len", Value::Int(0));
        append_raw(inst, &joined)?;
    }
    goahead(interp, receiver, true)?;
    Ok(Value::None)
}

fn get_starttag_text(receiver: &Value, args: &[Value], kw: &Kw) -> R<Value> {
    unexpected_kw(kw, "get_starttag_text")?;
    if !args.is_empty() {
        return unsupported("HTMLParser.get_starttag_text with arguments");
    }
    attr(instance(receiver)?, "_HTMLParser__starttag_text")
}

fn set_cdata_mode(receiver: &Value, args: &[Value], kw: &mut Kw) -> R<Value> {
    let inst = instance(receiver)?;
    let elem = args.first().cloned().or_else(|| take_kw(kw, "elem"));
    let Some(elem) = elem else {
        return Err(type_error("HTMLParser.set_cdata_mode() missing 1 required positional argument: 'elem'"));
    };
    if args.len() > 1 {
        return unsupported("HTMLParser.set_cdata_mode with extra arguments");
    }
    let escapable = take_kw(kw, "escapable").unwrap_or(Value::Bool(false));
    unexpected_kw(kw, "set_cdata_mode")?;
    let Value::Str(name) = elem else { return unsupported("HTMLParser.set_cdata_mode of a non-string") };
    set_attr(inst, "cdata_elem", Value::string(name.to_lowercase()));
    set_attr(inst, "_escapable", Value::Bool(escapable.truthy()));
    Ok(Value::None)
}

fn clear_cdata_mode(receiver: &Value, args: &[Value], kw: &Kw) -> R<Value> {
    unexpected_kw(kw, "clear_cdata_mode")?;
    if !args.is_empty() {
        return unsupported("HTMLParser.clear_cdata_mode with arguments");
    }
    let inst = instance(receiver)?;
    set_attr(inst, "cdata_elem", Value::None);
    set_attr(inst, "_escapable", Value::Bool(true));
    Ok(Value::None)
}

fn set_support_cdata(receiver: &Value, args: &[Value], kw: &mut Kw) -> R<Value> {
    let flag = args.first().cloned().or_else(|| take_kw(kw, "flag")).unwrap_or(Value::Bool(true));
    unexpected_kw(kw, "_set_support_cdata")?;
    set_attr(instance(receiver)?, "_support_cdata", Value::Bool(flag.truthy()));
    Ok(Value::None)
}

fn goahead_method(interp: &mut Interp, receiver: &Value, args: &[Value], kw: &Kw) -> R<Value> {
    unexpected_kw(kw, "goahead")?;
    let [end] = args else { return unsupported("HTMLParser.goahead arguments") };
    goahead(interp, receiver, end.truthy())?;
    Ok(Value::None)
}

fn parse_index(
    interp: &mut Interp,
    receiver: &Value,
    args: &[Value],
    kw: &Kw,
    parse: impl FnOnce(&mut Interp, &Value, usize) -> R<i64>,
) -> R<Value> {
    unexpected_kw(kw, "parse")?;
    let [index] = args else { return unsupported("html.parser parse index") };
    let i = usize_of(index)?;
    Ok(Value::Int(parse(interp, receiver, i)?))
}

fn parse_comment_method(interp: &mut Interp, receiver: &Value, args: &[Value], kw: &mut Kw) -> R<Value> {
    let report = take_kw(kw, "report").unwrap_or(Value::Bool(true)).truthy();
    unexpected_kw(kw, "parse_comment")?;
    let Some(index) = args.first() else { return unsupported("parse_comment without an index") };
    Ok(Value::Int(parse_comment(interp, receiver, usize_of(index)?, report)?))
}

fn parse_bogus_method(interp: &mut Interp, receiver: &Value, args: &[Value], kw: &mut Kw) -> R<Value> {
    let report = take_kw(kw, "report").unwrap_or(Value::Int(1)).truthy();
    unexpected_kw(kw, "parse_bogus_comment")?;
    let Some(index) = args.first() else { return unsupported("parse_bogus_comment without an index") };
    Ok(Value::Int(parse_bogus_comment(interp, receiver, usize_of(index)?, report)?))
}

fn handle_startendtag(interp: &mut Interp, receiver: &Value, args: &[Value], kw: &Kw) -> R<Value> {
    unexpected_kw(kw, "handle_startendtag")?;
    let [tag, attrs] = args else { return unsupported("handle_startendtag arguments") };
    call(interp, receiver, "handle_starttag", vec![tag.clone(), attrs.clone()])?;
    call(interp, receiver, "handle_endtag", vec![tag.clone()])?;
    Ok(Value::None)
}

fn getpos(receiver: &Value, args: &[Value], kw: &Kw) -> R<Value> {
    unexpected_kw(kw, "getpos")?;
    if !args.is_empty() {
        return unsupported("HTMLParser.getpos with arguments");
    }
    let inst = instance(receiver)?;
    Ok(Value::tuple(vec![attr(inst, "lineno")?, attr(inst, "offset")?]))
}

fn updatepos_method(receiver: &Value, args: &[Value], kw: &Kw) -> R<Value> {
    unexpected_kw(kw, "updatepos")?;
    let [i, j] = args else { return unsupported("HTMLParser.updatepos arguments") };
    Ok(Value::Int(i64::try_from(updatepos(instance(receiver)?, usize_of(i)?, usize_of(j)?)?).unwrap_or(i64::MAX)))
}

fn usize_of(value: &Value) -> R<usize> {
    match value {
        Value::Int(n) if *n >= 0 => usize::try_from(*n).map_or_else(|_| unsupported("html.parser index"), Ok),
        Value::Bool(b) => Ok(usize::from(*b)),
        _ => unsupported("html.parser index that is not a whole number"),
    }
}

fn call(interp: &mut Interp, receiver: &Value, name: &str, args: Vec<Value>) -> R<Value> {
    super::builtins::call_method(interp, receiver.clone(), name, args, Vec::new())
}

fn call_index(interp: &mut Interp, receiver: &Value, name: &str, i: usize) -> R<i64> {
    match call(interp, receiver, name, vec![Value::Int(i64::try_from(i).unwrap_or(i64::MAX))])? {
        Value::Int(n) => Ok(n),
        Value::Bool(b) => Ok(i64::from(b)),
        other => unsupported(format!("html.parser.{name} returned {}", other.type_name())),
    }
}

fn rawdata(receiver: &Value) -> R<Text> {
    raw_text(instance(receiver)?)
}

fn slice(text: &str, i: usize, j: usize) -> &str {
    text.get(i..j).unwrap_or("")
}

fn starts(text: &str, i: usize, prefix: &str) -> bool {
    text.get(i..).is_some_and(|rest| rest.starts_with(prefix))
}

fn byte_at(text: &str, i: usize) -> Option<u8> {
    text.as_bytes().get(i).copied()
}

const fn is_space(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | b'\r' | b'\x0c' | b' ')
}

fn updatepos(inst: &Instance, i: usize, j: usize) -> R<usize> {
    if i >= j {
        return Ok(j);
    }
    let raw = raw_text(inst)?;
    let piece = slice(&raw, i, j);
    let lines = piece.bytes().filter(|b| *b == b'\n').count();
    if lines == 0 {
        let width = i64::try_from(char_len(piece)).unwrap_or(i64::MAX);
        let offset = int_attr(inst, "offset")?.saturating_add(width);
        set_attr(inst, "offset", Value::Int(offset));
    } else {
        let lineno = int_attr(inst, "lineno")?.saturating_add(i64::try_from(lines).unwrap_or(i64::MAX));
        set_attr(inst, "lineno", Value::Int(lineno));
        let after = piece.rsplit_once('\n').map_or("", |(_, tail)| tail);
        set_attr(inst, "offset", Value::Int(i64::try_from(char_len(after)).unwrap_or(i64::MAX)));
    }
    Ok(j)
}

fn emit_data(interp: &mut Interp, receiver: &Value, text: &str, convert: bool) -> R<()> {
    if text.is_empty() {
        return Ok(());
    }
    let data = if convert { unescape(text)? } else { text.to_string() };
    call(interp, receiver, "handle_data", vec![Value::string(data)])?;
    Ok(())
}

fn goahead(interp: &mut Interp, receiver: &Value, end: bool) -> R<()> {
    let inst = instance(receiver)?;
    let raw = raw_text(inst)?;
    let convert = bool_attr(inst, "convert_charrefs")?;
    let mut i = 0usize;
    let n = raw.len();
    while i < n {
        let Some(j) = interesting_end(inst, &raw, i, n, convert)? else { break };
        if i < j {
            let escapable = bool_attr(inst, "_escapable")?;
            emit_data(interp, receiver, slice(&raw, i, j), convert && escapable)?;
        }
        i = updatepos(inst, i, j)?;
        if i == n {
            break;
        }
        let Some(next) = scan_special(interp, receiver, inst, &raw, i, n, end)? else { break };
        i = next;
    }
    if end && i < n {
        let escapable = bool_attr(inst, "_escapable")?;
        emit_data(interp, receiver, slice(&raw, i, n), convert && escapable)?;
        i = updatepos(inst, i, n)?;
    }
    set_attr(inst, "rawdata", Value::str(slice(&raw, i, n)));
    Ok(())
}

fn interesting_end(inst: &Instance, raw: &str, i: usize, n: usize, convert: bool) -> R<Option<usize>> {
    let cdata = match attr(inst, "cdata_elem")? {
        Value::None => None,
        Value::Str(name) => Some(name),
        other => return unsupported(format!("html.parser.cdata_elem that is {}", other.type_name())),
    };
    let escapable = bool_attr(inst, "_escapable")?;
    if convert && cdata.is_none() {
        if let Some(at) = memchr(b'<', raw.as_bytes().get(i..).unwrap_or(&[])) {
            return Ok(Some(i.saturating_add(at)));
        }
        let from = i.max(n.saturating_sub(34));
        if let Some(amp) = raw.get(from..).and_then(|tail| tail.rfind('&')) {
            let amp = from.saturating_add(amp);
            let tail = raw.get(amp..).unwrap_or("");
            if !tail.bytes().any(|b| matches!(b, b'\t' | b'\n' | b'\r' | b'\x0c' | b' ' | b';')) {
                return Ok(None);
            }
        }
        return Ok(Some(n));
    }
    if let Some(elem) = cdata {
        return Ok(find_cdata(raw, i, &elem, escapable && !convert));
    }
    Ok(Some(memchr2(b'&', b'<', raw.as_bytes().get(i..).unwrap_or(&[])).map_or(n, |at| i.saturating_add(at))))
}

fn scan_special(
    interp: &mut Interp,
    receiver: &Value,
    inst: &Instance,
    raw: &str,
    i: usize,
    n: usize,
    end: bool,
) -> R<Option<usize>> {
    if starts(raw, i, "<") {
        scan_markup(interp, receiver, inst, raw, i, n, end)
    } else if starts(raw, i, "&#") {
        scan_charref(interp, receiver, inst, raw, i, n, end)
    } else if starts(raw, i, "&") {
        scan_entityref(interp, receiver, inst, raw, i, n, end)
    } else {
        unsupported("html.parser scan lost its place")
    }
}

fn scan_markup(
    interp: &mut Interp,
    receiver: &Value,
    inst: &Instance,
    raw: &str,
    i: usize,
    n: usize,
    end: bool,
) -> R<Option<usize>> {
    let k = if starttag_open(raw, i) {
        call_index(interp, receiver, "parse_starttag", i)?
    } else if starts(raw, i, "</") {
        call_index(interp, receiver, "parse_endtag", i)?
    } else if starts(raw, i, "<!--") {
        call_index(interp, receiver, "parse_comment", i)?
    } else if starts(raw, i, "<?") {
        call_index(interp, receiver, "parse_pi", i)?
    } else if starts(raw, i, "<!") {
        call_index(interp, receiver, "parse_html_declaration", i)?
    } else if i.saturating_add(1) < n || end {
        call(interp, receiver, "handle_data", vec![Value::str("<")])?;
        i64::try_from(i.saturating_add(1)).unwrap_or(i64::MAX)
    } else {
        return Ok(None);
    };
    let k = if k < 0 {
        if !end {
            return Ok(None);
        }
        finish_incomplete(interp, receiver, raw, i, n)?
    } else {
        usize::try_from(k).unwrap_or(n)
    };
    Ok(Some(updatepos(inst, i, k)?))
}

fn scan_charref(
    interp: &mut Interp,
    receiver: &Value,
    inst: &Instance,
    raw: &str,
    i: usize,
    n: usize,
    end: bool,
) -> R<Option<usize>> {
    if let Some((name, k, closed)) = charref(raw, i) {
        call(interp, receiver, "handle_charref", vec![Value::string(name)])?;
        let k = if closed { k } else { k.saturating_sub(1) };
        return Ok(Some(updatepos(inst, i, k)?));
    }
    if incomplete_charref(raw, i) {
        if end {
            call(interp, receiver, "handle_charref", vec![Value::string(slice(raw, i.saturating_add(2), n).to_string())])?;
            return Ok(Some(updatepos(inst, i, n)?));
        }
        return Ok(None);
    }
    if i.saturating_add(3) < n {
        call(interp, receiver, "handle_data", vec![Value::str("&#")])?;
        return Ok(Some(updatepos(inst, i, i.saturating_add(2))?));
    }
    Ok(None)
}

fn scan_entityref(
    interp: &mut Interp,
    receiver: &Value,
    inst: &Instance,
    raw: &str,
    i: usize,
    n: usize,
    end: bool,
) -> R<Option<usize>> {
    if let Some((name, k, closed)) = entityref(raw, i) {
        call(interp, receiver, "handle_entityref", vec![Value::string(name)])?;
        let k = if closed { k } else { k.saturating_sub(1) };
        return Ok(Some(updatepos(inst, i, k)?));
    }
    if incomplete_entity(raw, i) {
        if end {
            call(interp, receiver, "handle_entityref", vec![Value::string(slice(raw, i.saturating_add(1), n).to_string())])?;
            return Ok(Some(updatepos(inst, i, n)?));
        }
        return Ok(None);
    }
    if i.saturating_add(1) < n {
        call(interp, receiver, "handle_data", vec![Value::str("&")])?;
        return Ok(Some(updatepos(inst, i, i.saturating_add(1))?));
    }
    Ok(None)
}

fn finish_incomplete(interp: &mut Interp, receiver: &Value, raw: &str, i: usize, n: usize) -> R<usize> {
    let inst = instance(receiver)?;
    if starttag_open(raw, i) {
        // Incomplete start tag at EOF is left as data by the caller falling through? CPython `pass`.
    } else if starts(raw, i, "</") {
        if i.saturating_add(2) == n {
            call(interp, receiver, "handle_data", vec![Value::str("</")])?;
        } else if endtag_open(raw, i) {
            // `pass`
        } else {
            call(interp, receiver, "handle_comment", vec![Value::string(slice(raw, i.saturating_add(2), n).to_string())])?;
        }
    } else if starts(raw, i, "<!--") {
        let mut j = n;
        for suffix in ["--!", "--", "-"] {
            if raw.get(i.saturating_add(4)..).is_some_and(|tail| tail.ends_with(suffix)) {
                j = j.saturating_sub(suffix.len());
                break;
            }
        }
        call(interp, receiver, "handle_comment", vec![Value::string(slice(raw, i.saturating_add(4), j).to_string())])?;
    } else if starts(raw, i, "<![CDATA[") && bool_attr(inst, "_support_cdata")? {
        call(interp, receiver, "unknown_decl", vec![Value::string(slice(raw, i.saturating_add(3), n).to_string())])?;
    } else if raw.get(i..i.saturating_add(9)).is_some_and(|head| head.eq_ignore_ascii_case("<!doctype")) {
        call(interp, receiver, "handle_decl", vec![Value::string(slice(raw, i.saturating_add(2), n).to_string())])?;
    } else if starts(raw, i, "<!") {
        call(interp, receiver, "handle_comment", vec![Value::string(slice(raw, i.saturating_add(2), n).to_string())])?;
    } else if starts(raw, i, "<?") {
        call(interp, receiver, "handle_pi", vec![Value::string(slice(raw, i.saturating_add(2), n).to_string())])?;
    }
    Ok(n)
}

fn starttag_open(raw: &str, i: usize) -> bool {
    byte_at(raw, i) == Some(b'<') && byte_at(raw, i.saturating_add(1)).is_some_and(|b| b.is_ascii_alphabetic())
}

fn endtag_open(raw: &str, i: usize) -> bool {
    starts(raw, i, "</") && byte_at(raw, i.saturating_add(2)).is_some_and(|b| b.is_ascii_alphabetic())
}

fn find_cdata(raw: &str, i: usize, elem: &str, entities: bool) -> Option<usize> {
    if elem == "plaintext" {
        // CPython sets `interesting` to `\\z`, which matches at the end of the buffer.
        return Some(raw.len());
    }
    let bytes = raw.as_bytes();
    let mut at = i;
    while at < raw.len() {
        if entities && byte_at(raw, at) == Some(b'&') {
            return Some(at);
        }
        if starts_ignore_case(raw, at, "</") {
            let name_at = at.saturating_add(2);
            if starts_ignore_case(raw, name_at, elem) {
                let after = name_at.saturating_add(elem.len());
                if after == raw.len() || byte_at(raw, after).is_some_and(|b| is_space(b) || b == b'/' || b == b'>') {
                    return Some(at);
                }
            }
        }
        at = at.saturating_add(1);
        while at < raw.len() && bytes.get(at).is_some_and(|b| !b.is_ascii()) {
            at = at.saturating_add(1);
        }
    }
    None
}

fn starts_ignore_case(raw: &str, i: usize, prefix: &str) -> bool {
    raw.get(i..).is_some_and(|rest| rest.len() >= prefix.len() && rest.get(..prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(prefix)))
}

fn charref(raw: &str, i: usize) -> Option<(String, usize, bool)> {
    let rest = raw.get(i.saturating_add(2)..)?;
    let (digits, radix) = if rest.starts_with(['x', 'X']) {
        (rest.get(1..)?, 16)
    } else {
        (rest, 10)
    };
    let count = digits.bytes().take_while(|b| char::from(*b).is_digit(radix)).count();
    if count == 0 {
        return None;
    }
    let after = i.saturating_add(2).saturating_add(usize::from(radix == 16)).saturating_add(count);
    let next = raw.get(after..)?.chars().next()?;
    // CPython's `charref` ends on `[^0-9a-fA-F]`, including after a decimal reference.
    if next.is_ascii_hexdigit() {
        return None;
    }
    let closed = next == ';';
    let end = after.saturating_add(next.len_utf8());
    let name = slice(raw, i.saturating_add(2), after).to_string();
    Some((name, end, closed))
}

fn incomplete_charref(raw: &str, i: usize) -> bool {
    let rest = raw.get(i.saturating_add(2)..).unwrap_or("");
    rest.starts_with(|c: char| c.is_ascii_digit())
        || rest.starts_with(['x', 'X']) && rest.get(1..).is_some_and(|tail| tail.starts_with(|c: char| c.is_ascii_hexdigit()))
}

fn entityref(raw: &str, i: usize) -> Option<(String, usize, bool)> {
    let rest = raw.get(i.saturating_add(1)..)?;
    let mut chars = rest.char_indices();
    let (_, first) = chars.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    let mut end = first.len_utf8();
    for (at, c) in chars {
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '.') {
            end = at.saturating_add(c.len_utf8());
        } else {
            let closed = c == ';';
            let name = slice(rest, 0, at).to_string();
            return Some((name, i.saturating_add(1).saturating_add(at).saturating_add(c.len_utf8()), closed));
        }
    }
    let _ = end;
    None
}

fn incomplete_entity(raw: &str, i: usize) -> bool {
    raw.get(i.saturating_add(1)..).is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_alphabetic() || c == '#'))
}

fn parse_html_declaration(interp: &mut Interp, receiver: &Value, i: usize) -> R<i64> {
    let raw = rawdata(receiver)?;
    if starts(&raw, i, "<!--") {
        return parse_comment(interp, receiver, i, true);
    }
    if starts(&raw, i, "<![CDATA[") && bool_attr(instance(receiver)?, "_support_cdata")? {
        let Some(found) = raw.get(i.saturating_add(9)..).and_then(|tail| tail.find("]]>")) else { return Ok(-1) };
        let end = i.saturating_add(9).saturating_add(found);
        call(interp, receiver, "unknown_decl", vec![Value::string(slice(&raw, i.saturating_add(3), end).to_string())])?;
        return Ok(i64::try_from(end.saturating_add(3)).unwrap_or(i64::MAX));
    }
    if raw.get(i..i.saturating_add(9)).is_some_and(|head| head.eq_ignore_ascii_case("<!doctype")) {
        let Some(found) = raw.get(i.saturating_add(9)..).and_then(|tail| tail.find('>')) else { return Ok(-1) };
        let gt = i.saturating_add(9).saturating_add(found);
        call(interp, receiver, "handle_decl", vec![Value::string(slice(&raw, i.saturating_add(2), gt).to_string())])?;
        return Ok(i64::try_from(gt.saturating_add(1)).unwrap_or(i64::MAX));
    }
    parse_bogus_comment(interp, receiver, i, true)
}

fn parse_comment(interp: &mut Interp, receiver: &Value, i: usize, report: bool) -> R<i64> {
    let raw = rawdata(receiver)?;
    let from = i.saturating_add(4);
    let abrupt = match raw.get(from..) {
        Some(rest) if rest.starts_with('>') => Some((from, from.saturating_add(1))),
        Some(rest) if rest.starts_with("->") => Some((from, from.saturating_add(2))),
        _ => None,
    };
    let matched = if let Some(found) = abrupt {
        found
    } else if let Some(at) = find_comment_close(&raw, from) {
        at
    } else {
        return Ok(-1);
    };
    if report {
        call(interp, receiver, "handle_comment", vec![Value::string(slice(&raw, from, matched.0).to_string())])?;
    }
    Ok(i64::try_from(matched.1).unwrap_or(i64::MAX))
}

fn find_comment_close(raw: &str, from: usize) -> Option<(usize, usize)> {
    let tail = raw.get(from..)?;
    let mut search = 0usize;
    while let Some(at) = tail.get(search..).and_then(|rest| rest.find("--")) {
        let start = search.saturating_add(at);
        let after = start.saturating_add(2);
        if tail.get(after..).is_some_and(|rest| rest.starts_with('>')) {
            return Some((from.saturating_add(start), from.saturating_add(after).saturating_add(1)));
        }
        if tail.get(after..).is_some_and(|rest| rest.starts_with("!>")) {
            return Some((from.saturating_add(start), from.saturating_add(after).saturating_add(2)));
        }
        search = start.saturating_add(1);
    }
    None
}

fn parse_bogus_comment(interp: &mut Interp, receiver: &Value, i: usize, report: bool) -> R<i64> {
    let raw = rawdata(receiver)?;
    let Some(found) = raw.get(i.saturating_add(2)..).and_then(|tail| tail.find('>')) else { return Ok(-1) };
    let pos = i.saturating_add(2).saturating_add(found);
    if report {
        call(interp, receiver, "handle_comment", vec![Value::string(slice(&raw, i.saturating_add(2), pos).to_string())])?;
    }
    Ok(i64::try_from(pos.saturating_add(1)).unwrap_or(i64::MAX))
}

fn parse_pi(interp: &mut Interp, receiver: &Value, i: usize) -> R<i64> {
    let raw = rawdata(receiver)?;
    let Some(found) = raw.get(i.saturating_add(2)..).and_then(|tail| tail.find('>')) else { return Ok(-1) };
    let j = i.saturating_add(2).saturating_add(found);
    call(interp, receiver, "handle_pi", vec![Value::string(slice(&raw, i.saturating_add(2), j).to_string())])?;
    Ok(i64::try_from(j.saturating_add(1)).unwrap_or(i64::MAX))
}

fn parse_starttag(interp: &mut Interp, receiver: &Value, i: usize) -> R<i64> {
    let inst = instance(receiver)?;
    set_attr(inst, "_HTMLParser__starttag_text", Value::None);
    let endpos = check_for_whole_start_tag(interp, receiver, i)?;
    if endpos < 0 {
        return Ok(endpos);
    }
    let endpos = usize::try_from(endpos).unwrap_or(0);
    let raw = rawdata(receiver)?;
    set_attr(inst, "_HTMLParser__starttag_text", Value::string(slice(&raw, i, endpos).to_string()));
    let Some((tag, mut k)) = tagfind(&raw, i.saturating_add(1)) else {
        return unsupported("html.parser start tag without a name");
    };
    let tag = tag.to_lowercase();
    set_attr(inst, "lasttag", Value::string(tag.clone()));
    let mut attrs = Vec::new();
    while k < endpos {
        let Some(found) = attrfind(&raw, k) else { break };
        let value = match found.value {
            None => Value::None,
            Some(text) => Value::string(unescape_attr(&text)?),
        };
        attrs.push(Value::tuple(vec![Value::string(found.name.to_lowercase()), value]));
        k = found.end;
    }
    let end = slice(&raw, k, endpos).trim();
    if end != ">" && end != "/>" {
        call(interp, receiver, "handle_data", vec![Value::string(slice(&raw, i, endpos).to_string())])?;
        return Ok(i64::try_from(endpos).unwrap_or(i64::MAX));
    }
    let attrs = Value::list(attrs);
    if end.ends_with("/>") {
        call(interp, receiver, "handle_startendtag", vec![Value::string(tag), attrs])?;
    } else {
        call(interp, receiver, "handle_starttag", vec![Value::string(tag.clone()), attrs])?;
        let scripting = bool_attr(inst, "scripting")?;
        if CDATA.contains(&tag.as_str()) || scripting && tag == "noscript" || tag == "plaintext" {
            call(
                interp,
                receiver,
                "set_cdata_mode",
                vec![Value::string(tag)],
            )?;
        } else if RCDATA.contains(&tag.as_str()) {
            let method = interp.get_attr(receiver, "set_cdata_mode")?;
            interp.call(method, vec![Value::string(tag)], vec![(intern("escapable"), Value::Bool(true))])?;
        }
    }
    Ok(i64::try_from(endpos).unwrap_or(i64::MAX))
}

fn check_for_whole_start_tag(_interp: &mut Interp, receiver: &Value, i: usize) -> R<i64> {
    let raw = rawdata(receiver)?;
    let end = locatetagend(&raw, i.saturating_add(1));
    if byte_at(&raw, end.saturating_sub(1)) != Some(b'>') {
        return Ok(-1);
    }
    Ok(i64::try_from(end).unwrap_or(i64::MAX))
}

fn parse_endtag(interp: &mut Interp, receiver: &Value, i: usize) -> R<i64> {
    let raw = rawdata(receiver)?;
    if raw.get(i.saturating_add(2)..).and_then(|tail| tail.find('>')).is_none() {
        return Ok(-1);
    }
    if !endtag_open(&raw, i) {
        if byte_at(&raw, i.saturating_add(2)) == Some(b'>') {
            return Ok(i64::try_from(i.saturating_add(3)).unwrap_or(i64::MAX));
        }
        return parse_bogus_comment(interp, receiver, i, true);
    }
    let end = locatetagend(&raw, i.saturating_add(2));
    if byte_at(&raw, end.saturating_sub(1)) != Some(b'>') {
        return Ok(-1);
    }
    let Some((tag, _)) = tagfind(&raw, i.saturating_add(2)) else {
        return unsupported("html.parser end tag without a name");
    };
    call(interp, receiver, "handle_endtag", vec![Value::string(tag.to_lowercase())])?;
    call(interp, receiver, "clear_cdata_mode", Vec::new())?;
    Ok(i64::try_from(end).unwrap_or(i64::MAX))
}

fn tagfind(raw: &str, i: usize) -> Option<(&str, usize)> {
    let first = raw.get(i..)?.chars().next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    let mut end = i.saturating_add(first.len_utf8());
    while let Some(c) = raw.get(end..).and_then(|rest| rest.chars().next()) {
        if matches!(c, '\t' | '\n' | '\r' | '\x0c' | ' ' | '/' | '>') {
            break;
        }
        end = end.saturating_add(c.len_utf8());
    }
    let name = slice(raw, i, end);
    Some((name, skip_tag_space(raw, end)))
}

fn tag_name_end(raw: &str, i: usize) -> Option<usize> {
    let first = raw.get(i..)?.chars().next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    let mut end = i.saturating_add(first.len_utf8());
    while let Some(c) = raw.get(end..).and_then(|rest| rest.chars().next()) {
        if matches!(c, '\t' | '\n' | '\r' | '\x0c' | ' ' | '/' | '>') {
            break;
        }
        end = end.saturating_add(c.len_utf8());
    }
    Some(end)
}

fn skip_tag_space(raw: &str, mut i: usize) -> usize {
    loop {
        match byte_at(raw, i) {
            Some(b) if is_space(b) => i = i.saturating_add(1),
            Some(b'/') if byte_at(raw, i.saturating_add(1)) != Some(b'>') => i = i.saturating_add(1),
            _ => return i,
        }
    }
}

/// `locatetagend` treats `/` as whitespace, including the slash of `/>`.
fn skip_locate_space(raw: &str, mut i: usize) -> usize {
    while matches!(byte_at(raw, i), Some(b) if is_space(b) || b == b'/') {
        i = i.saturating_add(1);
    }
    i
}

struct Attr {
    name: String,
    value: Option<String>,
    end: usize,
}

fn attrfind(raw: &str, i: usize) -> Option<Attr> {
    let prev = byte_at(raw, i.checked_sub(1)?)?;
    if !(prev == b'\'' || prev == b'"' || is_space(prev) || prev == b'/') {
        return None;
    }
    let first = raw.get(i..)?.chars().next()?;
    if matches!(first, '\t' | '\n' | '\r' | '\x0c' | ' ' | '/' | '>') {
        return None;
    }
    let mut end = i.saturating_add(first.len_utf8());
    while let Some(c) = raw.get(end..).and_then(|rest| rest.chars().next()) {
        if matches!(c, '\t' | '\n' | '\r' | '\x0c' | ' ' | '/' | '=' | '>') {
            break;
        }
        end = end.saturating_add(c.len_utf8());
    }
    if end == i {
        return None;
    }
    let name = slice(raw, i, end).to_string();
    let mut at = end;
    let mut value = None;
    let saved = at;
    while byte_at(raw, at).is_some_and(is_space) {
        at = at.saturating_add(1);
    }
    if byte_at(raw, at) == Some(b'=') {
        at = at.saturating_add(1);
        while byte_at(raw, at).is_some_and(is_space) {
            at = at.saturating_add(1);
        }
        let (text, next) = attr_value(raw, at)?;
        value = Some(text);
        at = next;
    } else {
        at = saved;
    }
    Some(Attr { name, value, end: skip_tag_space(raw, at) })
}

fn attr_value(raw: &str, i: usize) -> Option<(String, usize)> {
    match byte_at(raw, i) {
        Some(q @ (b'\'' | b'"')) => {
            let rest = raw.get(i.saturating_add(1)..)?;
            let close = rest.find(char::from(q))?;
            let text = slice(raw, i, i.saturating_add(1).saturating_add(close).saturating_add(1)).to_string();
            let inner = slice(&text, 1, text.len().saturating_sub(1)).to_string();
            Some((inner, i.saturating_add(1).saturating_add(close).saturating_add(1)))
        }
        Some(_) => {
            let mut end = i;
            while let Some(c) = raw.get(end..).and_then(|rest| rest.chars().next()) {
                if matches!(c, '>' | '\t' | '\n' | '\r' | '\x0c' | ' ') {
                    break;
                }
                end = end.saturating_add(c.len_utf8());
            }
            Some((slice(raw, i, end).to_string(), end))
        }
        None => Some((String::new(), i)),
    }
}

fn locatetagend(raw: &str, i: usize) -> usize {
    let Some(name_end) = tag_name_end(raw, i) else { return i };
    let mut at = skip_locate_space(raw, name_end);
    loop {
        let before = at;
        let Some(found) = attrfind(raw, at) else { break };
        at = skip_locate_space(raw, found.end);
        if at == before {
            break;
        }
    }
    if byte_at(raw, at) == Some(b'>') { at.saturating_add(1) } else { at }
}

fn unescape_attr(text: &str) -> R<String> {
    if !text.contains('&') {
        return Ok(text.to_string());
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(rest.get(..at).unwrap_or(""));
        rest = rest.get(at..).unwrap_or("");
        if let Some((consumed, replacement)) = attr_charref(rest)? {
            out.push_str(&replacement);
            rest = rest.get(consumed..).unwrap_or("");
        } else {
            out.push('&');
            rest = rest.get(1..).unwrap_or("");
        }
    }
    out.push_str(rest);
    Ok(out)
}

fn attr_charref(rest: &str) -> R<Option<(usize, String)>> {
    let body = rest.get(1..).unwrap_or("");
    if let Some(digits) = body.strip_prefix('#') {
        let (digits, hex) = digits.strip_prefix(['x', 'X']).map_or((digits, false), |tail| (tail, true));
        let count = digits.bytes().take_while(|b| if hex { b.is_ascii_hexdigit() } else { b.is_ascii_digit() }).count();
        if count == 0 {
            return Ok(None);
        }
        let mut consumed = 1usize.saturating_add(1).saturating_add(usize::from(hex)).saturating_add(count);
        let after = rest.get(consumed..).and_then(|tail| tail.chars().next());
        if matches!(after, Some(';' | '=')) {
            consumed = consumed.saturating_add(1);
        }
        let piece = rest.get(..consumed).unwrap_or(rest);
        return Ok(Some((consumed, unescape(piece)?)));
    }
    let count = body.bytes().take_while(u8::is_ascii_alphanumeric).count();
    if count == 0 || !body.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return Ok(None);
    }
    let mut consumed = 1usize.saturating_add(count);
    let after = rest.get(consumed..).and_then(|tail| tail.chars().next());
    let marker = matches!(after, Some(';' | '='));
    if marker {
        consumed = consumed.saturating_add(1);
    }
    let piece = rest.get(..consumed).unwrap_or(rest);
    if after != Some('=') {
        let name = piece.get(1..).unwrap_or("");
        if entity(name).is_some() {
            return Ok(Some((consumed, unescape(piece)?)));
        }
    }
    Ok(Some((consumed, piece.to_string())))
}
