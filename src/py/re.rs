//! The `re` module on top of fancy-regex, translating Python syntax and iteration rules.

use super::builtins::{Kw, arity, char_len, expect_int, no_kw, take_kw};
use super::interp::{Ex, Interp, R, unsupported};
use super::objects::{MatchObj, Obj, Pattern};
use super::shared::Text;
use super::value::{ExcKind, Key, Map, Value, mark_unreproducible};
use regex_automata::util::prefilter::Prefilter;
use regex_automata::util::primitives::{NonMaxUsize, PatternID};
use regex_automata::{Input, MatchKind, Span, meta};
use smallvec::{SmallVec, smallvec};
use std::cell::RefCell;
use std::fmt::Write as _;
use std::rc::Rc;
use std::str::Chars;

pub const IGNORECASE: i64 = 2;
pub const MULTILINE: i64 = 8;
pub const DOTALL: i64 = 16;
pub const UNICODE: i64 = 32;
pub const VERBOSE: i64 = 64;
pub const ASCII: i64 = 256;

/// The characters that `\w`, `\d`, `\s` and their relatives stand for, chosen by the text to be
/// searched. A full Unicode class is most of the cost of compiling a pattern, and nearly all text
/// is ASCII.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Classes {
    /// For ASCII text, where the rest of Unicode cannot occur.
    Ascii,
    /// The regex engine's own Unicode classes.
    Engine,
    /// Those of `re.ASCII`, in ASCII text or in any.
    Flagged,
    FlaggedInAny,
    /// `CPython`'s word characters, for text with characters the engine disagrees about.
    Python,
}

impl Classes {
    const fn word(self) -> (&'static str, &'static str) {
        match self {
            Self::Ascii | Self::Flagged | Self::FlaggedInAny => ("[0-9A-Za-z_]", "[^0-9A-Za-z_]"),
            Self::Engine => ("\\w", "\\W"),
            Self::Python => (WORD, NON_WORD),
        }
    }

    /// What `\w`, `\W`, `\d`, `\D`, `\s` or `\S` matches.
    const fn escape(self, letter: char) -> &'static str {
        match (letter, self) {
            ('w', _) => self.word().0,
            ('W', _) => self.word().1,
            ('d', Self::Ascii | Self::Flagged | Self::FlaggedInAny) => "[0-9]",
            ('D', Self::Ascii | Self::Flagged | Self::FlaggedInAny) => "[^0-9]",
            ('d', _) => "\\d",
            ('D', _) => "\\D",
            ('s', Self::Ascii) => "[\\t-\\r\\x1c-\\x20]",
            (_, Self::Ascii) => "[^\\t-\\r\\x1c-\\x20]",
            ('s', Self::Flagged | Self::FlaggedInAny) => "[\\t-\\r\\x20]",
            (_, Self::Flagged | Self::FlaggedInAny) => "[^\\t-\\r\\x20]",
            ('s', _) => "[\\s\\x1c-\\x1f]",
            _ => "[^\\s\\x1c-\\x1f]",
        }
    }
}

/// Translate Python regex syntax to fancy-regex syntax, or report it as unsupported.
fn translate(src: &str, flags: i64, classes: Classes) -> Result<String, String> {
    let mut out = String::with_capacity(src.len().saturating_add(16));
    let mut prefix = String::new();
    for (flag, letter) in [(IGNORECASE, 'i'), (MULTILINE, 'm'), (DOTALL, 's')] {
        if flags & flag != 0 {
            prefix.push(letter);
        }
    }
    let mut chars = leading_flags(src, &mut prefix)?;
    let multiline = prefix.contains('m');
    if !prefix.is_empty() {
        out.push_str("(?");
        out.push_str(&prefix);
        out.push(')');
    }
    let mut groups = Groups::default();
    let mut repeat = Repeat::None;
    while let Some(c) = chars.next() {
        let bounds = if c == '{' { repeat_bounds(chars.as_str()) } else { None };
        repeat = repeat.then(if bounds.is_some() {
            '{'
        } else if c == '{' {
            ' '
        } else {
            c
        })?;
        match c {
            '[' => character_class(&mut chars, &mut out, classes)?,
            '\\' => {
                let mut ahead = chars.as_str().chars();
                if let Some(number @ 1..) = ahead.next().and_then(|c| c.to_digit(10)) {
                    if prefix.contains('i') {
                        return Err("case-insensitive backreference".into());
                    }
                    groups.refer(|group| group.number == number)?;
                }
                pattern_escape(&mut chars, &mut out, false, classes)?;
            }
            '$' => out.push_str(if multiline { "(?:$)" } else { "(?=\\n?\\z)" }),
            '{' => {
                if let Some((bounds, tail)) = bounds {
                    out.push_str(if bounds.starts_with(',') { "{0" } else { "{" });
                    out.push_str(bounds);
                    out.push('}');
                    chars = tail.chars();
                } else {
                    out.push_str("\\{");
                }
            }
            '}' => out.push_str("\\}"),
            '(' => {
                let rest = chars.as_str();
                if let Some(name) = rest.strip_prefix("?P=") {
                    let (name, tail) = name.split_once(')').unwrap_or((name, ""));
                    if prefix.contains('i') {
                        return Err("case-insensitive backreference".into());
                    }
                    groups.refer(|group| group.name == Some(name))?;
                    out.push_str("\\k<");
                    out.push_str(name);
                    out.push('>');
                    chars = tail.chars();
                } else {
                    if let Some(rest) = rest.strip_prefix("?P<") {
                        groups.open(Some(rest.split_once('>').map_or("", |(name, _)| name)))?;
                        out.push_str("(?P<");
                        chars = rest.chars();
                        continue;
                    }
                    if let Some(group) = rest.strip_prefix('?') {
                        groups.open.push(None);
                        match group.chars().next() {
                            Some(':' | '=' | '!' | '>') => {}
                            Some('<') if group.starts_with("<=") || group.starts_with("<!") => {}
                            Some('#') => return Err("comment group".into()),
                            Some('(') => return Err("conditional group".into()),
                            _ => return Err("inline flag group".into()),
                        }
                    } else {
                        groups.open(None)?;
                    }
                    out.push('(');
                }
            }
            ')' => {
                groups.closed.extend(groups.open.pop().flatten());
                out.push(')');
            }
            other => out.push(other),
        }
    }
    Ok(out)
}

/// Adds the flags of the `(?i)` groups `src` starts with to `flags`, and returns the rest.
fn leading_flags<'a>(src: &'a str, flags: &mut String) -> Result<Chars<'a>, String> {
    let mut chars = src.chars();
    while let Some(inner) = chars.as_str().strip_prefix("(?")
        && inner.starts_with(|c: char| c.is_ascii_lowercase())
    {
        let suffix = inner.trim_start_matches(|c: char| c.is_ascii_alphabetic());
        let Some(rest) = suffix.strip_prefix(')') else { break };
        for letter in inner.get(..inner.len().saturating_sub(suffix.len())).unwrap_or_default().chars() {
            match letter {
                'i' | 'm' | 's' => flags.push(letter),
                'u' => {}
                _ => return Err(format!("inline flag {letter}")),
            }
        }
        chars = rest.chars();
    }
    Ok(chars)
}

/// The groups of a pattern read so far.
#[derive(Default)]
struct Groups<'a> {
    count: u32,
    /// The parentheses still open, `None` for those that do not capture.
    open: Vec<Option<Group<'a>>>,
    closed: Vec<Group<'a>>,
}

struct Group<'a> {
    number: u32,
    name: Option<&'a str>,
}

impl<'a> Groups<'a> {
    fn open(&mut self, name: Option<&'a str>) -> Result<(), String> {
        if let Some(name) = name {
            let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
            if !name.starts_with(|c: char| word(c) && !c.is_ascii_digit()) || !name.chars().all(word) {
                return Err("group name".into());
            }
            if self.open.iter().flatten().chain(&self.closed).any(|group| group.name == Some(name)) {
                return Err("redefined group name".into());
            }
        }
        self.count = self.count.saturating_add(1);
        self.open.push(Some(Group { number: self.count, name }));
        Ok(())
    }

    /// `CPython` rejects a reference to a group that has not ended.
    fn refer(&self, to: impl FnMut(&Group<'a>) -> bool) -> Result<(), String> {
        if self.closed.iter().any(to) { Ok(()) } else { Err("reference to an unfinished group".into()) }
    }
}

/// Whether the pattern read so far ends in a quantifier, which `CPython` does not let another
/// follow.
#[derive(Clone, Copy)]
enum Repeat {
    None,
    /// A `?` or `+` may still make it lazy or possessive.
    Plain,
    Suffixed,
}

impl Repeat {
    fn then(self, next: char) -> Result<Self, String> {
        match (self, next) {
            (Self::None, '*' | '+' | '?' | '{') => Ok(Self::Plain),
            (Self::Plain, '?' | '+') => Ok(Self::Suffixed),
            (_, '*' | '+' | '?' | '{') => Err("multiple repeat".into()),
            _ => Ok(Self::None),
        }
    }
}

fn repeat_bounds(rest: &str) -> Option<(&str, &str)> {
    let digits = |c: char| c.is_ascii_digit();
    let after_min = rest.trim_start_matches(digits);
    let after_max = after_min.strip_prefix(',').map_or(after_min, |s| s.trim_start_matches(digits));
    let tail = after_max.strip_prefix('}')?;
    let bounds = rest.get(..rest.len().saturating_sub(after_max.len()))?;
    (!matches!(bounds, "" | ",")).then_some((bounds, tail))
}

/// Where a character class is in reading a range such as `a-z`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Range {
    Closed,
    /// After a character that a `-` would make the start of a range.
    Start,
    /// After that `-`.
    Open,
}

fn character_class(chars: &mut Chars<'_>, out: &mut String, classes: Classes) -> Result<(), String> {
    // `CPython` warns about what may one day be set operations.
    if chars.as_str().starts_with('[') {
        return Err("possible nested set".into());
    }
    out.push('[');
    if chars.as_str().starts_with('^') {
        chars.next();
        out.push('^');
    }
    if chars.as_str().starts_with(']') {
        chars.next();
        out.push_str("\\]");
    }
    let mut first = true;
    let mut range = Range::Closed;
    while let Some(c) = chars.next() {
        let doubled = match range {
            Range::Open => c == '-',
            Range::Start if c == '-' => false,
            _ => !first && matches!(c, '-' | '&' | '~' | '|') && chars.as_str().starts_with(c),
        };
        if doubled {
            return Err("possible set operation".into());
        }
        let many = c == '\\' && chars.as_str().starts_with(['w', 'W', 'd', 'D', 's', 'S']);
        range = match range {
            // A range cannot start or end with a class of characters.
            Range::Open if many => return Err("character range with a class".into()),
            Range::Start if c == '-' => Range::Open,
            Range::Open => Range::Closed,
            _ if many => {
                let mut rest = chars.as_str().chars().skip(1);
                if rest.next() == Some('-') && rest.next() != Some(']') {
                    return Err("character range with a class".into());
                }
                Range::Closed
            }
            _ => Range::Start,
        };
        match c {
            ']' if !first => {
                out.push(']');
                return Ok(());
            }
            '\\' => pattern_escape(chars, out, true, classes)?,
            '[' | '&' | '~' => push_escape(out, c),
            // A `-` that does not make a range.
            '-' if range != Range::Open || chars.as_str().starts_with(']') => push_escape(out, c),
            other => out.push(other),
        }
        first = false;
    }
    Err("unterminated character set".into())
}

fn push_escape(out: &mut String, c: char) {
    out.push('\\');
    out.push(c);
}

/// The character with the code that the next `digits` say.
fn character_code(chars: &mut Chars<'_>, out: &mut String, digits: usize) -> Result<(), String> {
    let code = chars.as_str().get(..digits).filter(|code| code.bytes().all(|digit| digit.is_ascii_hexdigit()));
    let code = code.and_then(|code| u32::from_str_radix(code, 16).ok()).filter(|code| char::from_u32(*code).is_some());
    let code = code.ok_or("this character code")?;
    chars.nth(digits.saturating_sub(1));
    write!(out, "\\x{{{code:x}}}").map_err(|_| "cannot write a character code".into())
}

fn pattern_escape(chars: &mut Chars<'_>, out: &mut String, in_class: bool, classes: Classes) -> Result<(), String> {
    // One boundary can expand to four complete Unicode classes. Bound this
    // before compiling the matcher, including escapes inside character sets.
    if classes == Classes::Python && out.len() >= 1 << 20 {
        return Err("expanded Unicode word pattern exceeds 1 MiB".into());
    }
    let c = chars.next().ok_or("trailing backslash")?;
    match c {
        'x' => character_code(chars, out, 2)?,
        'u' => character_code(chars, out, 4)?,
        'U' => character_code(chars, out, 8)?,
        'f' => out.push_str("\\x0c"),
        'v' => out.push_str("\\x0b"),
        'a' => out.push_str("\\x07"),
        'b' if in_class => out.push_str("\\x08"),
        '0'..='9' | 'N' if in_class => return Err(format!("escape \\{c} in class")),
        'Z' | 'z' if !in_class => out.push_str("\\z"),
        '1'..='9' if chars.as_str().starts_with(|next: char| next.is_ascii_digit()) => {
            return Err("multi-digit backreference".into());
        }
        'w' | 'W' | 'd' | 'D' | 's' | 'S' => out.push_str(classes.escape(c)),
        'b' | 'B' if matches!(classes, Classes::Python | Classes::FlaggedInAny) && !in_class => {
            let word = classes.word().0;
            // The two sides must disagree for \b and agree for \B.
            let (right, other) = if c == 'b' { ('!', '=') } else { ('=', '!') };
            write!(out, "(?:(?<={word})(?{right}{word})|(?<!{word})(?{other}{word}))")
                .map_err(|_| "cannot write word boundary")?;
        }
        'n' | 't' | 'r' => push_escape(out, c),
        'b' | 'B' | 'A' | '1'..='9' if !in_class => push_escape(out, c),
        '0' | 'N' => return Err(format!("escape \\{c}")),
        c if c.is_ascii_alphanumeric() => return Err(format!("bad escape \\{c}")),
        c if in_class => {
            if c.is_ascii_punctuation() {
                out.push('\\');
            }
            out.push(c);
        }
        c => out.push_str(&fancy_regex::escape(c.encode_utf8(&mut [0; 4]))),
    }
    Ok(())
}

/// `anchor` is the way the pattern is about to be matched, as in `Matcher::new`.
pub fn compile(interp: &mut Interp, pattern: &Value, flags: i64, anchor: Option<bool>) -> R<Rc<Pattern>> {
    match pattern {
        Value::Str(source) => cached_pattern(interp, source, flags, anchor),
        Value::Obj(obj) if let Obj::Pattern(p) = &**obj => {
            if flags != 0 {
                return Err(Interp::exc(ExcKind::ValueError, "cannot process flags argument with a compiled pattern"));
            }
            Ok(p.clone())
        }
        Value::Bytes(_) => unsupported("bytes regular expressions"),
        // An unhashable one fails earlier, in the cache of compiled patterns.
        _ => Err(Interp::exc_inexact(ExcKind::TypeError, "first argument must be string or compiled pattern")),
    }
}

const WORD: &str = concat!("[", include_str!(concat!(env!("OUT_DIR"), "/word-class.txt")), "]");
const NON_WORD: &str = concat!("[^", include_str!(concat!(env!("OUT_DIR"), "/word-class.txt")), "]");
const WORD_DIFF: &[(char, char)] = include!(concat!(env!("OUT_DIR"), "/word-diff.rs"));

#[test]
fn python_word_classes_are_selective_and_bounded() {
    assert!(!needs_python_words(r"\b\w+", "élise 東京"));
    assert!(!needs_python_words(r"\d+", "²"));
    assert!(needs_python_words(r"\b\w+", "²"));
    assert!(needs_python_words(r"[\W]", "x\u{301}"));
    assert!(translate(&r"\b".repeat(256), 0, Classes::Python).is_err());
}

#[test]
fn sets_cpython_rejects_or_warns_about_are_declined() {
    for source in [r"[\s-z]", r"[\w-a]", r"[a-\d]", "[[a]", "[a&&b]", "[|a||b]", "[+--]", "[a-z--x]"] {
        assert!(translate(source, 0, Classes::Ascii).is_err(), "{source}");
    }
    for source in [r"[\w-]", r"[-\w]", "[a-]", "[^[]", "[--a]", r"[\[\]]", "[a-z-]", r"[\S\n]"] {
        assert!(translate(source, 0, Classes::Ascii).is_ok(), "{source}");
    }
}

fn needs_python_words(source: &str, text: &str) -> bool {
    if !source.as_bytes().windows(2).any(|pair| matches!(pair, b"\\w" | b"\\W" | b"\\b" | b"\\B")) || text.is_ascii() {
        return false;
    }
    text.chars().any(|c| !c.is_ascii() && WORD_DIFF.binary_search_by(|&(lo, hi)| c.clamp(lo, hi).cmp(&c)).is_ok())
}

/// The matcher for `text`, compiled the first time a pattern is used in this way on this kind of
/// text.
fn cached_is_ascii(text: &Text) -> bool {
    thread_local! {
        static CACHE: RefCell<Option<(Text, bool)>> = const { RefCell::new(None) };
    }
    if text.len() < 256 {
        return text.is_ascii();
    }
    if let Some(hit) = CACHE.with_borrow(|slot| {
        slot.as_ref().filter(|(t, _)| t.as_ptr() == text.as_ptr() && t.len() == text.len()).map(|&(_, asc)| asc)
    }) {
        return hit;
    }
    let asc = text.is_ascii();
    CACHE.with_borrow_mut(|slot| {
        *slot = Some((text.clone(), asc));
    });
    asc
}

fn cached_text_word_traits(text: &Text) -> (bool, bool) {
    thread_local! {
        static CACHE: RefCell<Option<(Text, bool, bool)>> = const { RefCell::new(None) };
    }
    let compute = || {
        const HIGH: u64 = 0x8080_8080_8080_8080;
        let mut has_diff = false;
        let mut has_345 = false;
        let bytes = text.as_bytes();
        let mut i = 0_usize;
        while let Some(chunk) = bytes.get(i..i.saturating_add(8)) {
            if let Ok(arr) = <[u8; 8]>::try_from(chunk)
                && (u64::from_ne_bytes(arr) & HIGH) == 0
            {
                i = i.saturating_add(8);
                continue;
            }
            let Some(&b) = bytes.get(i) else { break };
            if b < 0x80 {
                i = i.saturating_add(1);
                continue;
            }
            let Some(ch) = text.get(i..).and_then(|s| s.chars().next()) else { break };
            if ch == '\u{345}' {
                has_345 = true;
            }
            if !has_diff && WORD_DIFF.binary_search_by(|&(lo, hi)| ch.clamp(lo, hi).cmp(&ch)).is_ok() {
                has_diff = true;
            }
            if has_diff && has_345 {
                break;
            }
            i = i.saturating_add(ch.len_utf8());
        }
        if !(has_diff && has_345) {
            while let Some(&b) = bytes.get(i) {
                if b < 0x80 {
                    i = i.saturating_add(1);
                    continue;
                }
                let Some(ch) = text.get(i..).and_then(|s| s.chars().next()) else { break };
                if ch == '\u{345}' {
                    has_345 = true;
                }
                if !has_diff && WORD_DIFF.binary_search_by(|&(lo, hi)| ch.clamp(lo, hi).cmp(&ch)).is_ok() {
                    has_diff = true;
                }
                if has_diff && has_345 {
                    break;
                }
                i = i.saturating_add(ch.len_utf8());
            }
        }
        (has_diff, has_345)
    };
    if text.len() < 256 {
        return compute();
    }
    if let Some(hit) = CACHE.with_borrow(|slot| {
        slot.as_ref().filter(|(t, _, _)| t.as_ptr() == text.as_ptr() && t.len() == text.len()).map(|&(_, d, s)| (d, s))
    }) {
        return hit;
    }
    let traits = compute();
    CACHE.with_borrow_mut(|slot| {
        *slot = Some((text.clone(), traits.0, traits.1));
    });
    traits
}

fn cached_needs_python_words(source: &str, text: &Text) -> (bool, bool) {
    if !source.as_bytes().windows(2).any(|pair| matches!(pair, b"\\w" | b"\\W" | b"\\b" | b"\\B"))
        || cached_is_ascii(text)
    {
        return (false, false);
    }
    let (has_diff, has_345) = cached_text_word_traits(text);
    (has_diff, has_diff && has_345)
}

fn for_text(p: &Pattern, text: &str, anchor: Option<bool>) -> R<Rc<Matcher>> {
    // Fast path: default Unicode pattern with no \w/\d/\s/\b classes always uses Classes::Ascii.
    if p.flags & (ASCII | IGNORECASE) == 0
        && !p.classes
        && let Some((first_key, first)) = p.matchers.borrow().first()
        && *first_key == (Classes::Ascii, anchor)
    {
        return Ok(first.clone());
    }
    let Value::Str(source) = &p.source else { return unsupported("bytes pattern") };
    let classes = if p.flags & ASCII != 0 {
        if text.is_ascii() {
            Classes::Flagged
        } else if p.flags & IGNORECASE != 0 {
            return unsupported("ASCII-only case folding");
        } else {
            Classes::FlaggedInAny
        }
    } else if !p.classes || text.is_ascii() {
        Classes::Ascii
    } else if needs_python_words(source, text) {
        Classes::Python
    } else {
        Classes::Engine
    };
    // U+0345 is a combining mark whose simple fold is a Greek letter.
    // Folding the generated class would make it a word character.
    if classes == Classes::Python && text.contains('\u{345}') {
        let mut inline = String::new();
        let _ = leading_flags(source, &mut inline).map_err(Ex::Unsupported)?;
        if p.flags & IGNORECASE != 0 || inline.contains('i') {
            return unsupported("case-folded Unicode word class");
        }
    }
    let key = (classes, anchor);
    {
        let matchers = p.matchers.borrow();
        if let Some((first_key, first)) = matchers.first()
            && *first_key == key
        {
            return Ok(first.clone());
        }
        if let Some((_, matcher)) = matchers.iter().skip(1).find(|(made, _)| *made == key) {
            return Ok(matcher.clone());
        }
    }
    let matcher = Rc::new(compile_source(source, p.flags, classes, anchor)?);
    p.matchers.borrow_mut().push((key, matcher.clone()));
    Ok(matcher)
}

/// A verbose pattern without its whitespace and comments. Where those separate characters that
/// mean something else together, the pattern is left to `CPython`.
fn without_comments(source: &str) -> Result<String, String> {
    let mut out = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    let (mut in_class, mut escape) = (false, false);
    while let Some(c) = chars.next() {
        if !in_class && (matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c') || c == '#') {
            if c == '#' {
                chars.by_ref().find(|c| *c == '\n');
            }
            let next = chars.peek().copied().unwrap_or(' ');
            let (last, braces) =
                (out.chars().last(), out.rsplit_once('{').is_some_and(|(_, rest)| !rest.contains('}')));
            if braces
                || escape && next.is_ascii_alphanumeric()
                || matches!(last, Some('(' | '*' | '+' | '?' | '}')) && matches!(next, '?' | '+' | '*' | '{')
            {
                return Err("whitespace in this place of a verbose pattern".into());
            }
            continue;
        }
        out.push(c);
        escape = c == '\\' || escape && c.is_ascii_alphanumeric();
        match c {
            '\\' => {
                let escaped = chars.next().ok_or("bad escape (end of pattern)")?;
                out.push(escaped);
                escape = matches!(escaped, '0'..='9' | 'x' | 'u' | 'U' | 'N');
            }
            '[' if !in_class => {
                in_class = true;
                // A bracket right at the start is one of the characters.
                for first in ['^', ']'] {
                    out.extend(chars.next_if_eq(&first));
                }
            }
            ']' => in_class = false,
            _ => {}
        }
    }
    Ok(out)
}

fn compile_source(source: &str, flags: i64, classes: Classes, anchor: Option<bool>) -> R<Matcher> {
    if flags & VERBOSE != 0 {
        let source = without_comments(source).map_err(|m| Ex::Unsupported(format!("regex: {m}")))?;
        return compile_source(&source, flags & !VERBOSE, classes, anchor);
    }
    let translated = translate(source, flags, classes).map_err(|m| Ex::Unsupported(format!("regex: {m}")))?;
    let prefix = if anchor.is_none() { literal_prefix(source, flags) } else { None };
    Matcher::new(&translated, anchor, prefix.as_deref())
}

fn has_char_class(source: &str) -> bool {
    source
        .as_bytes()
        .windows(2)
        .any(|pair| matches!(pair, b"\\w" | b"\\W" | b"\\b" | b"\\B" | b"\\d" | b"\\D" | b"\\s" | b"\\S"))
}

fn cached_pattern(interp: &mut Interp, source: &Text, flags: i64, anchor: Option<bool>) -> R<Rc<Pattern>> {
    if flags & !(IGNORECASE | MULTILINE | DOTALL | UNICODE | ASCII | VERBOSE) != 0
        || flags & (UNICODE | ASCII) == UNICODE | ASCII
    {
        return unsupported("regex flags");
    }
    if let Some((last_src, last_flags, last_pat)) = &interp.last_regex
        && *last_flags == flags
        && **last_src == **source
    {
        return Ok(last_pat.clone());
    }
    let key = (source.clone(), flags);
    if let Some(pattern) = interp.regex_cache.get(&key) {
        interp.last_regex = Some((source.clone(), flags, pattern.clone()));
        return Ok(pattern.clone());
    }
    if flags & IGNORECASE != 0 && !source.is_ascii() {
        return unsupported("case-insensitive non-ASCII pattern");
    }
    let classes = if flags & ASCII == 0 { Classes::Ascii } else { Classes::Flagged };
    let matcher = compile_source(source, flags, classes, anchor)?;
    let pattern = Rc::new(Pattern {
        source: Value::Str(source.clone()),
        flags: if flags & ASCII == 0 { flags | UNICODE } else { flags },
        group_names: matcher.group_names(),
        classes: has_char_class(source),
        matchers: RefCell::new(vec![((classes, anchor), Rc::new(matcher))]),
    });
    interp.regex_cache.insert(key, pattern.clone());
    interp.last_regex = Some((source.clone(), flags, pattern.clone()));
    Ok(pattern)
}

/// The literal text every match of `source` begins with, if any. Conservative: it stops at
/// anything that is not a plain ASCII character or an escaped punctuation mark, gives up on
/// alternation and case folding, and drops a final character a quantifier makes optional.
fn literal_prefix(source: &str, flags: i64) -> Option<String> {
    if flags & IGNORECASE != 0 || source.contains('|') {
        return None;
    }
    let mut prefix = String::new();
    let mut chars = source.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_ascii_alphanumeric() || " _-,:;=\"'/@%&!~<>".contains(c) {
            prefix.push(c);
            chars.next();
        } else if c == '\\' {
            let mut ahead = chars.clone();
            ahead.next();
            match ahead.next() {
                Some(escaped) if escaped.is_ascii_punctuation() => {
                    prefix.push(escaped);
                    chars = ahead;
                }
                _ => break,
            }
        } else {
            break;
        }
    }
    if chars.peek().is_some_and(|c| matches!(c, '?' | '*' | '{')) {
        prefix.pop();
    }
    (!prefix.is_empty()).then_some(prefix)
}

/// Byte spans of a match's groups, the whole match first.
type Spans = Vec<Option<(usize, usize)>>;

/// A compiled pattern.
#[derive(Debug)]
pub enum Matcher {
    /// Without lookaround, backreferences or possessive repeats: matched in linear time.
    Regular(meta::Regex, RefCell<Option<Box<meta::Cache>>>),
    /// Sequential ASCII literals/classes/quantifiers matched in one forward pass with `memchr`
    /// prefiltering and no reverse DFA pass.
    SimpleAscii(Box<SimpleAscii>, meta::Regex, RefCell<Option<Box<meta::Cache>>>),
    /// `(class1{lo,hi}) lit1 (class2* (?:alt1|alt2|...) class2*) lit2` matched in O(n) via
    /// inner-literal scanning and delimiter checks without `PikeVM` or lazy DFA determinization.
    AltSpan(Box<AltSpan>, meta::Regex, RefCell<Option<Box<meta::Cache>>>),
    /// Matched by backtracking from each position in turn.
    Backtracking(fancy_regex::Regex),
    /// Matched by backtracking from one position. An extra last group takes part instead when
    /// the pattern does not match there, which stops the search from trying later positions.
    Anchored(fancy_regex::Regex, Option<Box<memchr::memmem::Finder<'static>>>),
}

#[derive(Debug, Clone, Copy)]
struct ByteSet([u64; 4]);

impl ByteSet {
    const fn empty() -> Self {
        Self([0; 4])
    }

    const fn insert(&mut self, byte: u8) {
        let bit = byte & 63;
        let [w0, w1, w2, w3] = &mut self.0;
        let mask = 1_u64 << bit;
        match byte >> 6 {
            0 => *w0 |= mask,
            1 => *w1 |= mask,
            2 => *w2 |= mask,
            _ => *w3 |= mask,
        }
    }

    const fn contains(self, byte: u8) -> bool {
        let [w0, w1, w2, w3] = self.0;
        let bit = byte & 63;
        let slot = match byte >> 6 {
            0 => w0,
            1 => w1,
            2 => w2,
            _ => w3,
        };
        (slot >> bit) & 1 != 0
    }

    const fn invert_utf8(&mut self) {
        let [w0, w1, w2, w3] = &mut self.0;
        *w0 = !*w0;
        *w1 = !*w1;
        *w2 = u64::MAX;
        *w3 = u64::MAX;
    }

    const fn is_disjoint(self, other: Self) -> bool {
        let [a0, a1, a2, a3] = self.0;
        let [b0, b1, b2, b3] = other.0;
        (a0 & b0 | a1 & b1 | a2 & b2 | a3 & b3) == 0
    }

    fn ascii_members(self) -> SmallVec<[u8; 4]> {
        let mut out = SmallVec::new();
        for b in 0_u8..128 {
            if self.contains(b) {
                out.push(b);
                if out.len() > 3 {
                    break;
                }
            }
        }
        out
    }

    /// If `self` matches every valid UTF-8 byte except 1-3 ASCII bytes, returns those stop bytes
    /// so we can scan with AVX2 `memchr` instead of a byte loop.
    fn stop_bytes(self) -> Option<SkipBytes> {
        let [_, _, w2, w3] = self.0;
        if w2 != u64::MAX || w3 != u64::MAX {
            return None;
        }
        let mut stops = SmallVec::<[u8; 4]>::new();
        for b in 0_u8..128 {
            if !self.contains(b) {
                stops.push(b);
                if stops.len() > 3 {
                    return None;
                }
            }
        }
        match *stops.as_slice() {
            [a] => Some(SkipBytes::One(a)),
            [a, b] => Some(SkipBytes::Two(a, b)),
            [a, b, c] => Some(SkipBytes::Three(a, b, c)),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum SkipBytes {
    One(u8),
    Two(u8, u8),
    Three(u8, u8, u8),
}

impl SkipBytes {
    const fn same(self, other: Self) -> bool {
        match (self, other) {
            (Self::One(a1), Self::One(b1)) => a1 == b1,
            (Self::Two(a1, a2), Self::Two(b1, b2)) => a1 == b1 && a2 == b2,
            (Self::Three(a1, a2, a3), Self::Three(b1, b2, b3)) => a1 == b1 && a2 == b2 && a3 == b3,
            _ => false,
        }
    }

    fn find(self, hay: &[u8]) -> Option<usize> {
        match self {
            Self::One(a) => memchr::memchr(a, hay),
            Self::Two(a, b) => memchr::memchr2(a, b, hay),
            Self::Three(a, b, c) => memchr::memchr3(a, b, c, hay),
        }
    }

    fn rfind(self, hay: &[u8]) -> Option<usize> {
        match self {
            Self::One(a) => memchr::memrchr(a, hay),
            Self::Two(a, b) => memchr::memrchr2(a, b, hay),
            Self::Three(a, b, c) => memchr::memrchr3(a, b, c, hay),
        }
    }
}

#[derive(Debug)]
enum AsciiAtom {
    Lit(Vec<u8>),
    Class { set: ByteSet, skip: Option<SkipBytes>, lo: usize, hi: Option<usize> },
}

impl AsciiAtom {
    fn can_start(&self) -> ByteSet {
        match self {
            Self::Lit(bytes) => {
                let mut set = ByteSet::empty();
                if let Some(&first) = bytes.first() {
                    set.insert(first);
                }
                set
            }
            Self::Class { set, .. } => *set,
        }
    }
}

#[derive(Debug)]
enum AltFinder {
    Skip(SkipBytes),
    Pre(Box<Prefilter>),
}

impl AltFinder {
    fn find(&self, hay: &[u8], start: usize) -> Option<usize> {
        match self {
            Self::Skip(skip) => hay.get(start..).and_then(|tail| skip.find(tail)).map(|off| start.saturating_add(off)),
            Self::Pre(pre) => pre.find(hay, Span::from(start..hay.len())).map(|m| m.start),
        }
    }
}

/// Fast O(n) matcher for patterns of the shape:
/// `(class1{lo,hi}) lit1 (class2* (?:alt1|alt2|...) class2*) lit2`
/// where `lit1`'s last byte and `lit2`'s first byte are NOT in `class2`, and every byte of every
/// inner literal alternative IS in `class2`.
#[derive(Debug)]
pub struct AltSpan {
    g1_set: ByteSet,
    g1_lo: usize,
    g1_hi: Option<usize>,
    g1_negated: bool,
    lit1: Vec<u8>,
    g2_skip: SkipBytes,
    alts: Vec<Vec<u8>>,
    alt_finder: AltFinder,
    lit2: Vec<u8>,
    g1_group: bool,
    g2_group: bool,
    total_groups: usize,
}

impl AltSpan {
    fn compile(expr: &fancy_regex::Expr, anchor: Option<bool>) -> Option<Self> {
        use fancy_regex::Expr;
        if anchor.is_some() {
            return None;
        }
        let Expr::Concat(parts) = expr else { return None };
        let [p0, p1, p2, p3] = parts.as_slice() else { return None };
        // Part 0: class1{lo,hi}, optionally wrapped in a capturing group.
        let (g1_inner, g1_group) = match p0 {
            Expr::Group(inner) => (inner.as_ref(), true),
            other => (other, false),
        };
        let Expr::Repeat { child: g1_child, lo: g1_lo, hi: g1_hi_raw, greedy: true } = g1_inner else {
            return None;
        };
        let Expr::Delegate { inner: g1_src, size: 1, casei: false } = g1_child.as_ref() else {
            return None;
        };
        let (g1_set, g1_negated) = parse_ascii_class(g1_src)?;
        let g1_hi = (*g1_hi_raw != usize::MAX).then_some(*g1_hi_raw);
        if g1_hi.is_some_and(|h| h < *g1_lo) {
            return None;
        }
        // Part 1: non-empty ASCII literal.
        let lit1 = literal_bytes(p1)?;
        // Part 2: class2* (?:alt1|alt2|...) class2*, optionally wrapped in a capturing group.
        let (g2_inner, g2_group) = match p2 {
            Expr::Group(inner) => (inner.as_ref(), true),
            other => (other, false),
        };
        let Expr::Concat(g2_parts) = g2_inner else { return None };
        let [g2_pre, g2_alt, g2_post] = g2_parts.as_slice() else { return None };
        let (g2_set, g2_skip) = parse_unbounded_class(g2_pre)?;
        let (g2_set_post, _) = parse_unbounded_class(g2_post)?;
        if g2_set.0 != g2_set_post.0 {
            return None;
        }
        let Expr::Alt(alt_exprs) = g2_alt else { return None };
        if alt_exprs.len() < 2 {
            return None;
        }
        let mut alts = Vec::with_capacity(alt_exprs.len());
        let mut first_bytes = SmallVec::<[u8; 4]>::new();
        for branch in alt_exprs {
            let bytes = literal_bytes(branch)?;
            if !bytes.iter().all(|&b| g2_set.contains(b)) {
                return None;
            }
            if let Some(&first) = bytes.first()
                && !first_bytes.contains(&first)
            {
                first_bytes.push(first);
            }
            alts.push(bytes);
        }
        let alt_finder = match *first_bytes.as_slice() {
            [a] => AltFinder::Skip(SkipBytes::One(a)),
            [a, b] => AltFinder::Skip(SkipBytes::Two(a, b)),
            [a, b, c] => AltFinder::Skip(SkipBytes::Three(a, b, c)),
            _ => AltFinder::Pre(Box::new(Prefilter::new(MatchKind::LeftmostFirst, &alts)?)),
        };
        // Part 3: non-empty ASCII literal.
        let lit2 = literal_bytes(p3)?;
        // Delimiters must not belong to class2 so segments are strictly disjoint.
        if g2_set.contains(*lit1.last()?) || g2_set.contains(*lit2.first()?) {
            return None;
        }
        let total_groups = 1_usize.saturating_add(usize::from(g1_group)).saturating_add(usize::from(g2_group));
        Some(Self {
            g1_set,
            g1_lo: *g1_lo,
            g1_hi,
            g1_negated,
            lit1,
            g2_skip,
            alts,
            alt_finder,
            lit2,
            g1_group,
            g2_group,
            total_groups,
        })
    }

    fn find_spans(&self, hay: &[u8], start: usize) -> Option<Spans> {
        let mut search_from = start.saturating_add(self.lit1.len()).saturating_add(self.g1_lo);
        while search_from < hay.len() {
            let p = self.alt_finder.find(hay, search_from)?;
            let Some(matched_alt) = self.alts.iter().find(|a| hay.get(p..).is_some_and(|t| t.starts_with(a))) else {
                search_from = p.saturating_add(1);
                continue;
            };
            let after_alt = p.saturating_add(matched_alt.len());
            // Find the full maximal `g2_set` run around `p..after_alt`.
            let left_window = hay.get(start..p)?;
            let g2_start = self.g2_skip.rfind(left_window).map_or(start, |i| start.saturating_add(i).saturating_add(1));
            let right_window = hay.get(after_alt..)?;
            let g2_end = self.g2_skip.find(right_window).map_or(hay.len(), |i| after_alt.saturating_add(i));
            // Verify `lit1` immediately before `g2_start` and `lit2` immediately after `g2_end`.
            let Some(g1_end) = g2_start.checked_sub(self.lit1.len()) else {
                search_from = g2_end.max(p.saturating_add(1));
                continue;
            };
            let lit1_ok = g1_end >= start && hay.get(g1_end..g2_start) == Some(self.lit1.as_slice());
            let lit2_ok = hay.get(g2_end..).is_some_and(|t| t.starts_with(&self.lit2));
            if !lit1_ok || !lit2_ok {
                search_from = g2_end.max(p.saturating_add(1));
                continue;
            }
            // Walk backward from `g1_end` through `g1_set` (counting UTF-8 scalars if bounded & negated).
            let count_scalars = self.g1_negated && self.g1_hi.is_some();
            let mut g1_start = g1_end;
            let mut count = 0_usize;
            while g1_start > start && self.g1_hi.is_none_or(|h| count < h) {
                let prev = g1_start.saturating_sub(1);
                let Some(&b) = hay.get(prev) else { break };
                if !self.g1_set.contains(b) {
                    break;
                }
                g1_start = prev;
                if !count_scalars || (b & 0xc0) != 0x80 {
                    count = count.saturating_add(1);
                }
            }
            if count < self.g1_lo {
                search_from = g2_end.max(p.saturating_add(1));
                continue;
            }
            let full_end = g2_end.saturating_add(self.lit2.len());
            let mut out = Vec::with_capacity(self.total_groups);
            out.push(Some((g1_start, full_end)));
            if self.g1_group {
                out.push(Some((g1_start, g1_end)));
            }
            if self.g2_group {
                out.push(Some((g2_start, g2_end)));
            }
            return Some(out);
        }
        None
    }
}

fn literal_bytes(expr: &fancy_regex::Expr) -> Option<Vec<u8>> {
    use fancy_regex::Expr;
    match expr {
        Expr::Literal { val, casei: false } if !val.is_empty() && val.is_ascii() => Some(val.as_bytes().to_vec()),
        Expr::Concat(parts) => {
            let mut out = Vec::new();
            for part in parts {
                out.extend_from_slice(&literal_bytes(part)?);
            }
            (!out.is_empty()).then_some(out)
        }
        _ => None,
    }
}

fn parse_unbounded_class(expr: &fancy_regex::Expr) -> Option<(ByteSet, SkipBytes)> {
    use fancy_regex::Expr;
    let Expr::Repeat { child, lo: 0, hi: usize::MAX, greedy: true } = expr else {
        return None;
    };
    let Expr::Delegate { inner, size: 1, casei: false } = child.as_ref() else {
        return None;
    };
    let (set, _) = parse_ascii_class(inner)?;
    let skip = set.stop_bytes()?;
    Some((set, skip))
}

#[derive(Debug)]
enum AsciiPrefilter {
    None,
    Byte(u8),
    Byte2(u8, u8),
    Byte3(u8, u8, u8),
    Memmem(Box<memchr::memmem::Finder<'static>>),
    /// First atom is `Class { set, lo, hi }` followed by mandatory literal starting with `byte`,
    /// where `byte` is NOT in `set`.
    Pivot {
        byte: u8,
        set: ByteSet,
        skip: Option<SkipBytes>,
        lo: usize,
        hi: Option<usize>,
    },
    /// First atom is `Class { set, lo, hi }` followed by a multi-byte mandatory literal (even if
    /// its bytes appear in `set`); jumps directly to each literal hit via `memmem`, walks back to
    /// the segment start, and delegates to `match_at` (when bytes are in `set`) or `match_tail(2)`
    /// (when the first byte is excluded from `set`) for 100% exact leftmost-first greedy semantics.
    PivotMemmem {
        finder: Box<memchr::memmem::Finder<'static>>,
        lit_len: usize,
        set: ByteSet,
        skip: Option<SkipBytes>,
        lo: usize,
        hi: Option<usize>,
        disjoint: bool,
        skip_on_fail: bool,
    },
}

#[derive(Debug)]
pub struct SimpleAscii {
    atoms: Vec<AsciiAtom>,
    prefilter: AsciiPrefilter,
    start_anchored: bool,
    end_anchored: bool,
    /// True when matching UTF-8 bytes produces the exact same spans as matching chars even on
    /// non-ASCII UTF-8 text (no counted `{m,n}` over multi-byte characters).
    utf8_safe: bool,
    /// Optional delimiter bytes that can NEVER appear anywhere inside any match of this pattern.
    /// Used to split large haystacks across worker threads with 100% exact boundary semantics.
    split_delims: Option<SkipBytes>,
    min_len: usize,
}

impl SimpleAscii {
    fn compile(expr: &fancy_regex::Expr, anchor: Option<bool>) -> Option<Self> {
        let mut atoms = Vec::new();
        let mut start_anchored = anchor.is_some();
        let mut end_anchored = anchor == Some(true);
        let mut utf8_safe = true;
        if !collect_ascii_atoms(expr, &mut atoms, &mut start_anchored, &mut end_anchored, &mut utf8_safe)
            || atoms.is_empty()
        {
            return None;
        }
        // Coalesce consecutive literal atoms.
        let mut merged: Vec<AsciiAtom> = Vec::with_capacity(atoms.len());
        for atom in atoms {
            if let (Some(AsciiAtom::Lit(prev)), AsciiAtom::Lit(next)) = (merged.last_mut(), &atom) {
                prev.extend_from_slice(next);
            } else {
                merged.push(atom);
            }
        }
        let min_len = merged.iter().fold(0_usize, |sum, a| match a {
            AsciiAtom::Lit(b) => sum.saturating_add(b.len()),
            AsciiAtom::Class { lo, .. } => sum.saturating_add(*lo),
        });
        let split_delims =
            if !start_anchored && !end_anchored && min_len >= 1 { find_split_delims(&merged) } else { None };
        let prefilter = if start_anchored { AsciiPrefilter::None } else { choose_prefilter(&merged) };
        Some(Self { atoms: merged, prefilter, start_anchored, end_anchored, utf8_safe, split_delims, min_len })
    }

    fn find_all_spans(&self, hay: &[u8]) -> Vec<(usize, usize)> {
        const PAR_THRESHOLD: usize = 1 << 20;
        let threads = super::pool::max_threads();
        if hay.len() >= PAR_THRESHOLD
            && threads > 1
            && let Some(delims) = self.split_delims
        {
            let mut ranges = SmallVec::<[(usize, usize); 4]>::new();
            let mut prev = 0_usize;
            let mut ok = true;
            for i in 1..threads {
                let target = hay.len().saturating_mul(i).checked_div(threads).unwrap_or(hay.len());
                let search_start = target.max(prev);
                if let Some(tail) = hay.get(search_start..)
                    && let Some(off) = delims.find(tail)
                {
                    let cut = search_start.saturating_add(off).saturating_add(1).min(hay.len());
                    ranges.push((prev, cut));
                    prev = cut;
                } else {
                    ok = false;
                    break;
                }
            }
            if ok {
                ranges.push((prev, hay.len()));
                let chunks = super::pool::parallel_map(&ranges, |&(s, e)| {
                    let slice = hay.get(s..e).unwrap_or_default();
                    let mut local = Vec::new();
                    let mut pos = 0_usize;
                    while let Some((a, b)) = self.find(slice, pos) {
                        local.push((s.saturating_add(a), s.saturating_add(b)));
                        pos = b.max(a.saturating_add(1));
                    }
                    local
                });
                let total: usize = chunks.iter().map(Vec::len).sum();
                let mut all = Vec::with_capacity(total);
                for local in chunks {
                    all.extend(local);
                }
                return all;
            }
        }
        let mut items = Vec::new();
        let mut pos = 0_usize;
        while let Some((start, end)) = self.find(hay, pos) {
            items.push((start, end));
            pos = end.max(start.saturating_add(1));
        }
        items
    }

    fn walk_back_pivot(
        hay: &[u8],
        start: usize,
        p: usize,
        set: ByteSet,
        skip: Option<SkipBytes>,
        hi: Option<usize>,
    ) -> usize {
        let earliest = hi.map_or(start, |h| p.saturating_sub(h).max(start));
        if let Some(stops) = skip
            && let Some(window) = hay.get(earliest..p)
        {
            return stops.rfind(window).map_or(earliest, |i| earliest.saturating_add(i).saturating_add(1));
        }
        let mut cur = p;
        while cur > earliest {
            let prev = cur.saturating_sub(1);
            if hay.get(prev).is_some_and(|&c| set.contains(c)) {
                cur = prev;
            } else {
                break;
            }
        }
        cur
    }

    fn find_pivot_memmem(
        &self,
        hay: &[u8],
        start: usize,
        finder: &memchr::memmem::Finder<'static>,
        lit_len: usize,
        (set, skip, lo, hi, disjoint, skip_on_fail): (ByteSet, Option<SkipBytes>, usize, Option<usize>, bool, bool),
    ) -> Option<(usize, usize)> {
        let mut search_from = start.saturating_add(lo);
        while search_from <= hay.len() {
            let off = finder.find(hay.get(search_from..)?)?;
            let p = search_from.saturating_add(off);
            let s = Self::walk_back_pivot(hay, start, p, set, skip, hi);
            if disjoint {
                if p.saturating_sub(s) >= lo
                    && let Some(end) = self.match_tail(hay, 2, p.saturating_add(lit_len))
                {
                    return Some((s, end));
                }
                search_from = p.saturating_add(1);
            } else if let Some(end) = self.match_at(hay, s) {
                return Some((s, end));
            } else if skip_on_fail
                && let Some(stops) = skip
                && let Some(tail) = hay.get(p.saturating_add(lit_len)..)
            {
                search_from = stops.find(tail).map_or_else(
                    || hay.len().saturating_add(1),
                    |i| p.saturating_add(lit_len).saturating_add(i).saturating_add(1),
                );
            } else {
                search_from = p.saturating_add(1);
            }
        }
        None
    }

    fn find(&self, hay: &[u8], start: usize) -> Option<(usize, usize)> {
        if start > hay.len() || hay.len().saturating_sub(start) < self.min_len {
            return None;
        }
        if self.start_anchored {
            return (start == 0).then(|| self.match_at(hay, 0).map(|end| (0, end))).flatten();
        }
        match &self.prefilter {
            AsciiPrefilter::PivotMemmem { finder, lit_len, set, skip, lo, hi, disjoint, skip_on_fail } => {
                return self.find_pivot_memmem(
                    hay,
                    start,
                    finder,
                    *lit_len,
                    (*set, *skip, *lo, *hi, *disjoint, *skip_on_fail),
                );
            }
            AsciiPrefilter::Pivot { byte, set, skip, lo, hi } => {
                let mut search_from = start.saturating_add(*lo);
                while search_from <= hay.len() {
                    let off = memchr::memchr(*byte, hay.get(search_from..)?)?;
                    let p = search_from.saturating_add(off);
                    let s = Self::walk_back_pivot(hay, start, p, *set, *skip, *hi);
                    if p.saturating_sub(s) >= *lo
                        && let Some(end) = self.match_tail(hay, 1, p)
                    {
                        return Some((s, end));
                    }
                    search_from = p.saturating_add(1);
                }
            }
            AsciiPrefilter::Byte(b) => {
                let mut pos = start;
                while pos <= hay.len() {
                    let off = memchr::memchr(*b, hay.get(pos..)?)?;
                    let at = pos.saturating_add(off);
                    if let Some(end) = self.match_at(hay, at) {
                        return Some((at, end));
                    }
                    pos = at.saturating_add(1);
                }
            }
            AsciiPrefilter::Byte2(a, b) => {
                let mut pos = start;
                while pos <= hay.len() {
                    let off = memchr::memchr2(*a, *b, hay.get(pos..)?)?;
                    let at = pos.saturating_add(off);
                    if let Some(end) = self.match_at(hay, at) {
                        return Some((at, end));
                    }
                    pos = at.saturating_add(1);
                }
            }
            AsciiPrefilter::Byte3(a, b, c) => {
                let mut pos = start;
                while pos <= hay.len() {
                    let off = memchr::memchr3(*a, *b, *c, hay.get(pos..)?)?;
                    let at = pos.saturating_add(off);
                    if let Some(end) = self.match_at(hay, at) {
                        return Some((at, end));
                    }
                    pos = at.saturating_add(1);
                }
            }
            AsciiPrefilter::Memmem(finder) => {
                let mut pos = start;
                while pos <= hay.len() {
                    let off = finder.find(hay.get(pos..)?)?;
                    let at = pos.saturating_add(off);
                    if let Some(end) = self.match_at(hay, at) {
                        return Some((at, end));
                    }
                    pos = at.saturating_add(1);
                }
            }
            AsciiPrefilter::None => {
                let mut pos = start;
                let limit = hay.len().saturating_sub(self.min_len);
                while pos <= limit {
                    if let Some(end) = self.match_at(hay, pos) {
                        return Some((pos, end));
                    }
                    pos = pos.saturating_add(1);
                }
            }
        }
        None
    }

    fn match_at(&self, hay: &[u8], pos: usize) -> Option<usize> {
        self.match_tail(hay, 0, pos)
    }

    fn match_tail(&self, hay: &[u8], atom_idx: usize, pos: usize) -> Option<usize> {
        self.match_tail_with_stop(hay, atom_idx, pos, None)
    }

    fn match_tail_with_stop(
        &self,
        hay: &[u8],
        atom_idx: usize,
        mut pos: usize,
        mut known_stop: Option<(SkipBytes, usize)>,
    ) -> Option<usize> {
        let mut idx = atom_idx;
        while let Some(atom) = self.atoms.get(idx) {
            match atom {
                AsciiAtom::Lit(bytes) => {
                    if let [b] = bytes.as_slice() {
                        if hay.get(pos) != Some(b) {
                            return None;
                        }
                        pos = pos.saturating_add(1);
                    } else {
                        let rest = hay.get(pos..)?;
                        if !rest.starts_with(bytes) {
                            return None;
                        }
                        pos = pos.saturating_add(bytes.len());
                    }
                    // Keep `known_stop` valid only when every byte in the literal cannot be a stop byte.
                    if let Some((ks, end)) = known_stop
                        && (pos > end || ks.find(bytes).is_some())
                    {
                        known_stop = None;
                    }
                    idx = idx.saturating_add(1);
                }
                AsciiAtom::Class { set, skip, lo, hi } => {
                    let max_take = hi.unwrap_or(usize::MAX).min(hay.len().saturating_sub(pos));
                    let mut stop_bound = None;
                    let take = skip.map_or_else(
                        || {
                            let mut cur = 0_usize;
                            while cur < max_take && hay.get(pos.saturating_add(cur)).is_some_and(|&c| set.contains(c)) {
                                cur = cur.saturating_add(1);
                            }
                            cur
                        },
                        |stops| {
                            if let Some((ks, end)) = known_stop
                                && ks.same(stops)
                                && pos <= end
                            {
                                stop_bound = Some((stops, end));
                                end.saturating_sub(pos).min(max_take)
                            } else if let Some(window) = hay.get(pos..pos.saturating_add(max_take)) {
                                let found = stops.find(window);
                                let run = found.unwrap_or(window.len());
                                if found.is_some() || pos.saturating_add(run) == hay.len() {
                                    stop_bound = Some((stops, pos.saturating_add(run)));
                                }
                                run
                            } else {
                                0
                            }
                        },
                    );
                    if take < *lo {
                        return None;
                    }
                    let next_idx = idx.saturating_add(1);
                    let Some(next_atom) = self.atoms.get(next_idx) else {
                        let end = pos.saturating_add(take);
                        return (!self.end_anchored || end == hay.len()).then_some(end);
                    };
                    if take == *lo || set.is_disjoint(next_atom.can_start()) {
                        pos = pos.saturating_add(take);
                        known_stop = stop_bound;
                        idx = next_idx;
                        continue;
                    }
                    // Fast greedy backtrack when the next atom begins with a literal byte:
                    // jump straight to each matching byte from right to left with AVX2 `memrchr`.
                    if let AsciiAtom::Lit(next_bytes) = next_atom
                        && let Some(&first_byte) = next_bytes.first()
                    {
                        let lo_pos = pos.saturating_add(*lo);
                        let mut hi_pos = pos.saturating_add(take).saturating_add(1).min(hay.len());
                        while hi_pos > lo_pos {
                            let window = hay.get(lo_pos..hi_pos)?;
                            let off = memchr::memrchr(first_byte, window)?;
                            let cand = lo_pos.saturating_add(off);
                            if let Some(end) = self.match_tail_with_stop(hay, next_idx, cand, stop_bound) {
                                return Some(end);
                            }
                            hi_pos = cand;
                        }
                        return None;
                    }
                    let mut try_take = take;
                    loop {
                        if let Some(end) =
                            self.match_tail_with_stop(hay, next_idx, pos.saturating_add(try_take), stop_bound)
                        {
                            return Some(end);
                        }
                        if try_take == *lo {
                            return None;
                        }
                        try_take = try_take.saturating_sub(1);
                    }
                }
            }
        }
        (!self.end_anchored || pos == hay.len()).then_some(pos)
    }
}

fn find_split_delims(atoms: &[AsciiAtom]) -> Option<SkipBytes> {
    // Union of all bytes that any atom in the pattern can match.
    let mut used = ByteSet::empty();
    for atom in atoms {
        match atom {
            AsciiAtom::Lit(bytes) => {
                for &b in bytes {
                    used.insert(b);
                }
            }
            AsciiAtom::Class { set, .. } => {
                let [a0, a1, a2, a3] = used.0;
                let [b0, b1, b2, b3] = set.0;
                used.0 = [a0 | b0, a1 | b1, a2 | b2, a3 | b3];
            }
        }
    }
    used.stop_bytes()
}

fn choose_prefilter(atoms: &[AsciiAtom]) -> AsciiPrefilter {
    match atoms.first() {
        Some(AsciiAtom::Lit(bytes)) => match bytes.as_slice() {
            [] => AsciiPrefilter::None,
            &[b] => AsciiPrefilter::Byte(b),
            _ => AsciiPrefilter::Memmem(Box::new(memchr::memmem::Finder::new(bytes).into_owned())),
        },
        Some(AsciiAtom::Class { set, skip, lo, hi }) => {
            if let Some(AsciiAtom::Lit(next_bytes)) = atoms.get(1)
                && let Some(&b) = next_bytes.first()
            {
                let disjoint = !set.contains(b);
                if next_bytes.len() >= 2 && (disjoint || next_bytes.len() >= 4) {
                    let skip_on_fail = hi.is_none() && skip.is_some_and(|st| st.find(next_bytes).is_none());
                    return AsciiPrefilter::PivotMemmem {
                        finder: Box::new(memchr::memmem::Finder::new(next_bytes).into_owned()),
                        lit_len: next_bytes.len(),
                        set: *set,
                        skip: *skip,
                        lo: *lo,
                        hi: *hi,
                        disjoint,
                        skip_on_fail,
                    };
                }
                if disjoint {
                    return AsciiPrefilter::Pivot { byte: b, set: *set, skip: *skip, lo: *lo, hi: *hi };
                }
            }
            if *lo >= 1 {
                let members = set.ascii_members();
                match *members.as_slice() {
                    [a] => return AsciiPrefilter::Byte(a),
                    [a, b] => return AsciiPrefilter::Byte2(a, b),
                    [a, b, c] => return AsciiPrefilter::Byte3(a, b, c),
                    _ => {}
                }
            }
            AsciiPrefilter::None
        }
        None => AsciiPrefilter::None,
    }
}

const fn utf8_any(newline: bool) -> ByteSet {
    let w0 = if newline { u64::MAX } else { !(1_u64 << b'\n') };
    ByteSet([w0, u64::MAX, u64::MAX, u64::MAX])
}

fn collect_ascii_atoms(
    expr: &fancy_regex::Expr,
    out: &mut Vec<AsciiAtom>,
    start_anchored: &mut bool,
    end_anchored: &mut bool,
    utf8_safe: &mut bool,
) -> bool {
    use fancy_regex::{Assertion, Expr};
    match expr {
        Expr::Empty => true,
        Expr::Assertion(Assertion::StartText) => {
            if out.is_empty() {
                *start_anchored = true;
                true
            } else {
                false
            }
        }
        Expr::Assertion(Assertion::EndText) => {
            *end_anchored = true;
            true
        }
        Expr::Literal { val, casei: false } if val.is_ascii() => {
            out.push(AsciiAtom::Lit(val.as_bytes().to_vec()));
            true
        }
        Expr::Any { newline } => {
            *utf8_safe = false;
            out.push(AsciiAtom::Class { set: utf8_any(*newline), skip: None, lo: 1, hi: Some(1) });
            true
        }
        Expr::Delegate { inner, size: 1, casei: false } => {
            let Some((set, negated)) = parse_ascii_class(inner) else { return false };
            if negated {
                *utf8_safe = false;
            }
            out.push(AsciiAtom::Class { set, skip: None, lo: 1, hi: Some(1) });
            true
        }
        Expr::Concat(parts) => parts
            .iter()
            .all(|part| !*end_anchored && collect_ascii_atoms(part, out, start_anchored, end_anchored, utf8_safe)),
        Expr::Repeat { child, lo, hi, greedy: true } => {
            if *hi < *lo {
                return false;
            }
            let hi_opt = (*hi != usize::MAX).then_some(*hi);
            let (set, negated) = match child.as_ref() {
                Expr::Literal { val, casei: false } if val.len() == 1 && val.is_ascii() => {
                    let mut s = ByteSet::empty();
                    if let Some(&b) = val.as_bytes().first() {
                        s.insert(b);
                    }
                    (s, false)
                }
                Expr::Any { newline } => (utf8_any(*newline), true),
                Expr::Delegate { inner, size: 1, casei: false } => {
                    let Some(parsed) = parse_ascii_class(inner) else { return false };
                    parsed
                }
                _ => return false,
            };
            if negated && (*lo > 1 || hi_opt.is_some()) {
                *utf8_safe = false;
            }
            if *lo == 0 && hi_opt == Some(0) {
                return true;
            }
            let skip = set.stop_bytes();
            out.push(AsciiAtom::Class { set, skip, lo: *lo, hi: hi_opt });
            true
        }
        _ => false,
    }
}

/// Parses a flat single-level ASCII character class string produced by `fancy_regex::Expr::Delegate`.
/// Returns `(byte_set, negated)`. When `negated` is true, bits 128..256 are set so valid UTF-8
/// continuation/leading bytes match identically to non-ASCII characters.
fn parse_ascii_class(src: &str) -> Option<(ByteSet, bool)> {
    let inner = src.strip_prefix('[')?.strip_suffix(']')?;
    let (negated, mut bytes) =
        inner.strip_prefix('^').map_or((false, inner.as_bytes()), |rest| (true, rest.as_bytes()));
    if bytes.is_empty() || !inner.is_ascii() {
        return None;
    }
    let next_byte = |b: &mut &[u8]| -> Option<u8> {
        let (&first, rest) = b.split_first()?;
        if first == b'\\' {
            let (&esc, tail) = rest.split_first()?;
            *b = tail;
            return Some(match esc {
                b'n' => b'\n',
                b'r' => b'\r',
                b't' => b'\t',
                b'f' => 0x0c,
                b'v' => 0x0b,
                b'a' => 0x07,
                b'x' => {
                    let (&h0, rest) = b.split_first()?;
                    let (&h1, rest) = rest.split_first()?;
                    let d0 = char::from(h0).to_digit(16)?;
                    let d1 = char::from(h1).to_digit(16)?;
                    *b = rest;
                    u8::try_from((d0 << 4) | d1).ok()?
                }
                c if c.is_ascii_punctuation() => c,
                _ => return None,
            });
        }
        if matches!(first, b'[' | b']') {
            return None;
        }
        *b = rest;
        Some(first)
    };
    let mut set = ByteSet::empty();
    while !bytes.is_empty() {
        let start = next_byte(&mut bytes)?;
        if start >= 128 {
            return None;
        }
        if let Some(after_dash) = bytes.strip_prefix(b"-")
            && !after_dash.is_empty()
        {
            bytes = after_dash;
            let end = next_byte(&mut bytes)?;
            if end < start || end >= 128 {
                return None;
            }
            for c in start..=end {
                set.insert(c);
            }
        } else {
            set.insert(start);
        }
    }
    if negated {
        set.invert_utf8();
    }
    Some((set, negated))
}

impl Matcher {
    /// `anchor` is whether a match must also end at the end of the text, for patterns that
    /// must match at its start. Every match starts with `prefix`.
    fn new(translated: &str, anchor: Option<bool>, prefix: Option<&str>) -> R<Self> {
        let (flags, body) = split_flag_prefix(translated);
        let end = if anchor == Some(true) { "\\z" } else { "" };
        let tree = fancy_regex::Expr::parse_tree(translated).map_err(|e| failure(&e))?;
        if !agrees(&tree.expr) {
            return unsupported("regex: repeated empty group or lookbehind of varying width");
        }
        if regular(&tree.expr) {
            let alt_span = AltSpan::compile(&tree.expr, anchor);
            let simple = if alt_span.is_none() { SimpleAscii::compile(&tree.expr, anchor) } else { None };
            let compiled = match anchor {
                Some(_) => engine(&format!("{flags}\\A(?:{body}){end}")),
                None => engine(translated),
            };
            if let Ok(regex) = compiled {
                return Ok(if let Some(fast) = alt_span {
                    Self::AltSpan(Box::new(fast), regex, RefCell::new(None))
                } else if let Some(fast) = simple {
                    Self::SimpleAscii(Box::new(fast), regex, RefCell::new(None))
                } else {
                    Self::Regular(regex, RefCell::new(None))
                });
            }
        }
        let build = |text: &str| {
            fancy_regex::RegexBuilder::new(text).backtrack_limit(10_000_000).build().map_err(|e| failure(&e))
        };
        if anchor.is_none() && prefix.is_none() {
            return build(translated).map(Self::Backtracking);
        }
        let finder = prefix.map(|text| Box::new(memchr::memmem::Finder::new(text.as_bytes()).into_owned()));
        build(&format!("{flags}\\G(?:(?:{body}){end}|())")).map(|regex| Self::Anchored(regex, finder))
    }

    fn group_names(&self) -> Vec<Option<Text>> {
        let names = |regex: &fancy_regex::Regex| Vec::from_iter(regex.capture_names().map(|name| name.map(Text::from)));
        match self {
            Self::Regular(regex, _) | Self::SimpleAscii(_, regex, _) | Self::AltSpan(_, regex, _) => {
                regex.group_info().pattern_names(PatternID::ZERO).map(|name| name.map(Text::from)).collect()
            }
            Self::Backtracking(regex) => names(regex),
            Self::Anchored(regex, _) => {
                let mut names = names(regex);
                names.pop();
                names
            }
        }
    }

    fn take_cache(&self) -> Option<Box<meta::Cache>> {
        match self {
            Self::Regular(regex, slot) | Self::SimpleAscii(_, regex, slot) | Self::AltSpan(_, regex, slot) => Some(
                slot.try_borrow_mut().ok().and_then(|mut c| c.take()).unwrap_or_else(|| Box::new(regex.create_cache())),
            ),
            _ => None,
        }
    }

    fn return_cache(&self, cache: Option<Box<meta::Cache>>) {
        if let Some(cache) = cache
            && let Self::Regular(_, slot) | Self::SimpleAscii(_, _, slot) | Self::AltSpan(_, _, slot) = self
            && let Ok(mut target) = slot.try_borrow_mut()
            && target.is_none()
        {
            *target = Some(cache);
        }
    }

    /// The match that begins at `start`, if any, for a matcher without an anchor.
    fn find_at(&self, text: &str, start: usize) -> R<Option<Spans>> {
        let (Self::Regular(regex, _) | Self::SimpleAscii(_, regex, _) | Self::AltSpan(_, regex, _)) = self else {
            let found = self.find(text, start)?;
            return Ok(found.filter(|groups| matches!(groups.first(), Some(Some((first, _))) if *first == start)));
        };
        let input = Input::new(text).span(start..text.len()).anchored(regex_automata::Anchored::Yes);
        let mut cache = self.take_cache();
        let mut slots: SmallVec<[_; 12]> = smallvec![None; regex.captures_len().saturating_mul(2)];
        let found = cache.as_mut().and_then(|cache| regex.search_slots_with(cache, &input, &mut slots));
        self.return_cache(cache);
        Ok(found.map(|_| slots.chunks(2).map(span).collect()))
    }

    /// The first match in `text` at or after `start`.
    fn find(&self, text: &str, mut start: usize) -> R<Option<Spans>> {
        match self {
            Self::AltSpan(fast, _, _) => Ok(fast.find_spans(text.as_bytes(), start)),
            Self::SimpleAscii(fast, regex, _) => {
                if fast.utf8_safe || text.is_ascii() {
                    return Ok(fast.find(text.as_bytes(), start).map(|(s, e)| vec![Some((s, e))]));
                }
                let mut cache = self.take_cache();
                let found = cache.as_mut().and_then(|c| {
                    let mut pair = [None; 2];
                    regex.search_slots_with(c, &Input::new(text).span(start..text.len()), &mut pair)?;
                    span(&pair).map(|range| vec![Some(range)])
                });
                self.return_cache(cache);
                Ok(found)
            }
            Self::Regular(regex, _) => {
                let input = Input::new(text).span(start..text.len());
                let mut cache = self.take_cache();
                let out = cache.as_mut().and_then(|c| {
                    if regex.captures_len() == 1 {
                        let mut pair = [None; 2];
                        regex.search_slots_with(c, &input, &mut pair).and_then(|_| span(&pair)).map(|r| vec![Some(r)])
                    } else {
                        let mut slots: SmallVec<[_; 12]> = smallvec![None; regex.captures_len().saturating_mul(2)];
                        regex.search_slots_with(c, &input, &mut slots).map(|_| slots.chunks(2).map(span).collect())
                    }
                });
                self.return_cache(cache);
                Ok(out)
            }
            Self::Backtracking(regex) => {
                Ok(regex.captures_from_pos(text, start).map_err(|e| failure(&e))?.map(|captures| spans(&captures)))
            }
            Self::Anchored(regex, None) => at(regex, text, start),
            Self::Anchored(regex, Some(finder)) => {
                while let Some(offset) = text.as_bytes().get(start..).and_then(|tail| finder.find(tail)) {
                    start = start.saturating_add(offset);
                    if let Some(found) = at(regex, text, start)? {
                        return Ok(Some(found));
                    }
                    // The prefix is ASCII, so the next byte starts a character.
                    start = start.saturating_add(1);
                }
                Ok(None)
            }
        }
    }
}

/// Both ends of a group, from the two slots the engine fills for it.
fn span(slots: &[Option<NonMaxUsize>]) -> Option<(usize, usize)> {
    let [Some(start), Some(end)] = slots else { return None };
    Some((start.get(), end.get()))
}

/// Compiles a pattern as `regex::Regex` does, less one step: working out a whole automaton in
/// advance for a small pattern. It takes longer than the few searches most patterns are for, and
/// the engine that works out only the states it meets is as fast once it has met them.
pub fn engine(pattern: &str) -> Result<meta::Regex, Box<meta::BuildError>> {
    let limits = meta::Config::new().nfa_size_limit(Some(10 << 20)).hybrid_cache_capacity(2 << 20).dfa(false);
    meta::Builder::new().configure(limits).build(pattern).map_err(Box::new)
}

fn failure(error: &fancy_regex::Error) -> Ex {
    Ex::Unsupported(format!("regex: {error}"))
}

/// Whether the pattern needs no backtracking, so the regex crate can match it.
fn regular(expr: &fancy_regex::Expr) -> bool {
    use fancy_regex::Expr;
    match expr {
        Expr::Empty | Expr::Any { .. } | Expr::Assertion(_) | Expr::Literal { .. } | Expr::Delegate { .. } => true,
        Expr::Concat(parts) | Expr::Alt(parts) => parts.iter().all(regular),
        Expr::Group(child) | Expr::Repeat { child, .. } => regular(child),
        _ => false,
    }
}

/// Whether matching the pattern gives `CPython`'s result. Three things differ: lookbehinds of
/// varying width are accepted, a repeated lookaround is skipped with the group around it, and
/// a repeated group that can match nothing does not end on an empty turn.
fn agrees(expr: &fancy_regex::Expr) -> bool {
    use fancy_regex::{Expr, LookAround};
    match expr {
        Expr::Concat(parts) | Expr::Alt(parts) => parts.iter().all(agrees),
        Expr::Repeat { child, hi, .. } => {
            let same_groups = !captures(child) || (least(child) > 0 || *hi <= 1 && !matches!(width(child), Some(0)));
            same_groups && agrees(child)
        }
        Expr::LookAround(child, LookAround::LookBehind | LookAround::LookBehindNeg) => {
            width(child).is_some() && agrees(child)
        }
        Expr::Group(child) | Expr::LookAround(child, _) | Expr::AtomicGroup(child) => agrees(child),
        _ => true,
    }
}

fn captures(expr: &fancy_regex::Expr) -> bool {
    use fancy_regex::Expr;
    match expr {
        Expr::Concat(parts) | Expr::Alt(parts) => parts.iter().any(captures),
        Expr::Repeat { child, .. } | Expr::LookAround(child, _) | Expr::AtomicGroup(child) => captures(child),
        Expr::Group(_) => true,
        _ => false,
    }
}

/// A lower bound on the number of characters a match of the pattern has.
fn least(expr: &fancy_regex::Expr) -> usize {
    use fancy_regex::Expr;
    match expr {
        Expr::Concat(parts) => parts.iter().map(least).fold(0, usize::saturating_add),
        Expr::Alt(parts) => parts.iter().map(least).min().unwrap_or_default(),
        Expr::Repeat { child, lo, .. } => least(child).saturating_mul(*lo),
        Expr::Group(child) | Expr::AtomicGroup(child) => least(child),
        _ => width(expr).unwrap_or_default(),
    }
}

/// How many characters every match of the pattern has, if that is always the same.
fn width(expr: &fancy_regex::Expr) -> Option<usize> {
    use fancy_regex::Expr;
    match expr {
        Expr::Empty | Expr::Assertion(_) | Expr::LookAround(..) => Some(0),
        Expr::Any { .. } => Some(1),
        Expr::Delegate { size, .. } => Some(*size),
        Expr::Literal { val, .. } => Some(val.chars().count()),
        Expr::Concat(parts) => parts.iter().try_fold(0_usize, |sum, part| sum.checked_add(width(part)?)),
        Expr::Alt(parts) => {
            let (first, rest) = parts.split_first()?;
            let size = width(first)?;
            rest.iter().all(|part| width(part) == Some(size)).then_some(size)
        }
        Expr::Repeat { child, lo, hi, .. } if lo == hi => width(child)?.checked_mul(*lo),
        Expr::Group(child) | Expr::AtomicGroup(child) => width(child),
        _ => None,
    }
}

fn spans(captures: &fancy_regex::Captures<'_>) -> Spans {
    captures.iter().map(|group| group.map(|m| (m.start(), m.end()))).collect()
}

/// The match of an anchored pattern at `start`.
fn at(regex: &fancy_regex::Regex, text: &str, start: usize) -> R<Option<Spans>> {
    let Some(captures) = regex.captures_from_pos(text, start).map_err(|e| failure(&e))? else { return Ok(None) };
    let mut groups = spans(&captures);
    Ok(if groups.pop().flatten().is_some() { None } else { Some(groups) })
}

fn capture_match(pattern: &Rc<Pattern>, matcher: &Matcher, text: &Text, start: usize) -> R<Option<MatchObj>> {
    let found = matcher.find(text, start)?;
    Ok(found.map(|groups| MatchObj { text: text.clone(), groups, pattern: pattern.clone(), pos: 0, endpos: None }))
}

fn whole_match(m: &MatchObj) -> R<(usize, usize)> {
    m.groups.first().copied().flatten().ok_or_else(|| Ex::Unsupported("missing whole regex match".into()))
}

fn split_flag_prefix(text: &str) -> (&str, &str) {
    if let Some((head, body)) = text.split_once(')')
        && let Some(flags) = head.strip_prefix("(?")
        && !flags.is_empty()
        && flags.chars().all(|c| matches!(c, 'i' | 'm' | 's'))
    {
        return text.split_at_checked(text.len().saturating_sub(body.len())).unwrap_or(("", text));
    }
    ("", text)
}

fn make_match(m: MatchObj) -> Value {
    Value::Obj(Rc::new(Obj::Match(m)))
}

/// Whether an empty match can be skipped by one character, as `CPython` does, without it
/// first retrying a nonempty branch at the same position.
fn empty_retry_safe(pattern: &Pattern) -> bool {
    matches!(&pattern.source, Value::Str(s) if !s.contains('|')
        && !["*?", "+?", "??", "}?"].iter().any(|marker| s.contains(marker)))
}

/// Successive non-overlapping matches, as `finditer` produces them.
pub struct Scan {
    pattern: Rc<Pattern>,
    matcher: Rc<Matcher>,
    text: Text,
    ascii: bool,
    cache: Option<Box<meta::Cache>>,
    slots: SmallVec<[Option<NonMaxUsize>; 12]>,
    pos: usize,
    must_advance: bool,
    done: bool,
}

impl std::fmt::Debug for Scan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Scan").field("pos", &self.pos).field("done", &self.done).finish_non_exhaustive()
    }
}

impl Drop for Scan {
    fn drop(&mut self) {
        self.matcher.return_cache(self.cache.take());
    }
}

impl Scan {
    fn new(pattern: Rc<Pattern>, text: Text) -> R<Self> {
        let matcher = for_text(&pattern, &text, None)?;
        let ascii = match matcher.as_ref() {
            Matcher::SimpleAscii(fast, _, _) => fast.utf8_safe || text.is_ascii(),
            _ => false,
        };
        let (cache, nslots) = match matcher.as_ref() {
            Matcher::SimpleAscii(..) if ascii => (None, 0),
            Matcher::Regular(regex, _) | Matcher::SimpleAscii(_, regex, _) => {
                (matcher.take_cache(), regex.captures_len().saturating_mul(2))
            }
            _ => (None, 0),
        };
        Ok(Self {
            pattern,
            matcher,
            text,
            ascii,
            cache,
            slots: smallvec![None; nslots],
            pos: 0,
            must_advance: false,
            done: false,
        })
    }

    pub fn next_match(&mut self) -> R<Option<MatchObj>> {
        while !self.done {
            let groups = match self.matcher.as_ref() {
                Matcher::AltSpan(fast, _, _) => {
                    let Some(found) = fast.find_spans(self.text.as_bytes(), self.pos) else { break };
                    found
                }
                Matcher::SimpleAscii(fast, _, _) if self.ascii => {
                    let Some((s, e)) = fast.find(self.text.as_bytes(), self.pos) else { break };
                    vec![Some((s, e))]
                }
                Matcher::Regular(regex, _) | Matcher::SimpleAscii(_, regex, _) => {
                    let input = Input::new(&*self.text).span(self.pos..self.text.len());
                    let Some(cache) = self.cache.as_mut() else {
                        return unsupported("missing regex cache");
                    };
                    if regex.captures_len() == 1 {
                        let mut pair = [None; 2];
                        let found = regex.search_slots_with(cache, &input, &mut pair);
                        if found.is_none() {
                            break;
                        }
                        let Some(range) = span(&pair) else { break };
                        vec![Some(range)]
                    } else {
                        self.slots.fill(None);
                        let found = regex.search_slots_with(cache, &input, &mut self.slots);
                        if found.is_none() {
                            break;
                        }
                        self.slots.chunks(2).map(span).collect()
                    }
                }
                other => {
                    let Some(found) = other.find(&self.text, self.pos)? else { break };
                    found
                }
            };
            let m = MatchObj { text: self.text.clone(), groups, pattern: self.pattern.clone(), pos: 0, endpos: None };
            let (start, end) = whole_match(&m)?;
            if self.must_advance && start == self.pos && end == self.pos {
                if !empty_retry_safe(&self.pattern) {
                    return unsupported("empty match retry with alternation");
                }
                let Some(c) = self.text.get(self.pos..).and_then(|tail| tail.chars().next()) else { break };
                self.pos = self.pos.saturating_add(c.len_utf8());
                self.must_advance = false;
            } else {
                self.pos = end;
                self.must_advance = start == end;
                return Ok(Some(m));
            }
        }
        self.done = true;
        Ok(None)
    }

    pub fn next_value(&mut self) -> R<Option<Value>> {
        Ok(self.next_match()?.map(make_match))
    }
}

fn all_matches<T>(pattern: &Rc<Pattern>, text: &Text, limit: usize, mut map: impl FnMut(MatchObj) -> T) -> R<Vec<T>> {
    let mut out = Vec::new();
    let mut scan = Scan::new(pattern.clone(), text.clone())?;
    while limit == 0 || out.len() < limit {
        let Some(m) = scan.next_match()? else { break };
        out.push(map(m));
    }
    Ok(out)
}

fn text_arg(v: &Value) -> R<Text> {
    match v {
        Value::Str(s) => Ok(s.clone()),
        _ if super::bytearray::bytes_of(v).is_some() => unsupported("bytes regex subject"),
        other => Err(Interp::exc(
            ExcKind::TypeError,
            format!("expected string or bytes-like object, got '{}'", other.type_name()),
        )),
    }
}

fn int_arg(value: Option<Value>, name: &str) -> R<i64> {
    value.map_or_else(|| Ok(0), |v| expect_int(&v, name))
}

fn missing_argument() -> Ex {
    Ex::Unsupported("missing validated regex argument".into())
}

/// Module-level function: re.<name>(pattern, ...).
pub fn module_function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    match name {
        "compile" => {
            let flags = int_arg(args.get(1).cloned().or_else(|| take_kw(&mut kw, "flags")), "flags")?;
            no_kw(&kw, name)?;
            arity(&args, 1, 2, name)?;
            let p = compile(interp, args.first().ok_or_else(missing_argument)?, flags, None)?;
            Ok(Value::Obj(Rc::new(Obj::Pattern(p))))
        }
        "escape" => {
            arity(&args, 1, 1, name)?;
            let s = args.first().ok_or_else(missing_argument)?;
            let (Value::Str(_) | Value::Bytes(_) | Value::Obj(_)) = s else {
                let name = s.type_name();
                return Err(Interp::type_error(format!("decoding to str: need a bytes-like object, {name} found")));
            };
            let s = text_arg(s)?;
            let mut out = String::with_capacity(s.len());
            for c in s.chars() {
                if "()[]{}?*+-|^$\\.&~# \t\n\r\x0b\x0c".contains(c) {
                    out.push('\\');
                }
                out.push(c);
            }
            Ok(Value::string(out))
        }
        "purge" => {
            interp.regex_cache.clear();
            interp.last_regex = None;
            Ok(Value::None)
        }
        _ => {
            // Fast path for `re.search(pat, text)` / `match` / `fullmatch` with no flags or kwargs.
            if kw.is_empty()
                && let [pattern, string] = args.as_slice()
                && matches!(name, "search" | "match" | "fullmatch")
            {
                let anchor = (name != "search").then_some(name == "fullmatch");
                let p = compile(interp, pattern, 0, anchor)?;
                let text = text_arg(string)?;
                let matcher = for_text(&p, &text, anchor)?;
                let found = capture_match(&p, &matcher, &text, 0)?;
                return Ok(found.map_or(Value::None, make_match));
            }
            // The pattern-taking functions. Positional count, maxsplit and the flags after them
            // show a DeprecationWarning; the matching functions take flags positionally.
            let mut args = args;
            let (max_positional, flags_position) = match name {
                "sub" | "subn" => {
                    deprecated_positions(
                        interp,
                        &mut args,
                        &mut kw,
                        3,
                        ("count", "'count' is passed as positional argument"),
                    )?;
                    (3, None)
                }
                "split" => {
                    let option = ("maxsplit", "'maxsplit' is passed as positional argument");
                    deprecated_positions(interp, &mut args, &mut kw, 2, option)?;
                    (2, None)
                }
                "match" | "search" | "fullmatch" | "findall" | "finditer" => (3, Some(2)),
                _ => return unsupported(format!("re.{name}")),
            };
            if args.len() > max_positional {
                return unsupported("re function with positional count or maxsplit");
            }
            let positional_flags = if flags_position == Some(args.len().saturating_sub(1)) { args.pop() } else { None };
            let keyword_flags = take_kw(&mut kw, "flags");
            if positional_flags.is_some() && keyword_flags.is_some() {
                return unsupported("re flags given twice");
            }
            let flags = int_arg(positional_flags.or(keyword_flags), "flags")?;
            let mut args = args.into_iter();
            let Some(pattern) = args.next() else {
                return Err(Interp::exc_inexact(ExcKind::TypeError, format!("{name}() missing required argument")));
            };
            let anchor = match name {
                "match" => Some(false),
                "fullmatch" => Some(true),
                _ => None,
            };
            let p = compile(interp, &pattern, flags, anchor)?;
            pattern_method(interp, &p, name, args.collect(), kw)
        }
    }
}

/// Makes the positional arguments from `at` on, an option and the flags, the keyword ones they
/// should have been.
fn deprecated_positions(
    interp: &mut Interp,
    args: &mut Vec<Value>,
    kw: &mut Kw,
    at: usize,
    (option, warning): (&str, &'static str),
) -> R<()> {
    if args.len() <= at {
        return Ok(());
    }
    let names = [option, "flags"];
    let given = args.drain(at..).collect::<Vec<_>>();
    if given.len() > names.len()
        || names.iter().zip(&given).any(|(name, _)| kw.iter().any(|(other, _)| **other == **name))
    {
        return unsupported("re function with too many arguments");
    }
    interp.deprecated(warning)?;
    kw.extend(names.into_iter().zip(given).map(|(name, value)| (Text::from(name), value)));
    Ok(())
}

/// Fast boolean check for `pat.search(text)` / `pat.match(text)` / `pat.fullmatch(text)` used in
/// boolean contexts (`if`, `while`, comprehension filters) without allocating a `Match`, `Spans`,
/// `args`, or `kw` vector. Returns `None` to fall back to the normal evaluation path.
pub fn pattern_is_match(p: &Rc<Pattern>, name: &str, text: &str) -> Option<bool> {
    let anchor = match name {
        "search" => None,
        "match" => Some(false),
        "fullmatch" => Some(true),
        _ => return None,
    };
    let matcher = for_text(p, text, anchor).ok()?;
    match &*matcher {
        Matcher::AltSpan(fast, _, _) => Some(fast.find_spans(text.as_bytes(), 0).is_some()),
        Matcher::SimpleAscii(fast, _, _) if fast.utf8_safe || text.is_ascii() => {
            Some(fast.find(text.as_bytes(), 0).is_some())
        }
        Matcher::Regular(regex, _) | Matcher::SimpleAscii(_, regex, _) => {
            let mut cache = matcher.take_cache();
            let found = cache.as_mut().map(|c| regex.search_half_with(c, &Input::new(text)).is_some());
            matcher.return_cache(cache);
            found
        }
        _ => None,
    }
}

/// Zero-clone fast path for [`module_is_match`] when `interp.last_regex` already holds `pat`.
pub fn last_regex_is_match(interp: &Interp, func: &str, pat: &str, text: &str) -> Option<bool> {
    let (last_src, last_flags, last_pat) = interp.last_regex.as_ref()?;
    if *last_flags != 0 || last_src.as_ref() != pat {
        return None;
    }
    pattern_is_match(last_pat, func, text)
}

/// Fast boolean check for `re.search(pat, text)` / `re.match(pat, text)` / `re.fullmatch(pat, text)`.
pub fn module_is_match(interp: &mut Interp, func: &str, pat: &Text, text: &str) -> Option<bool> {
    let anchor = match func {
        "search" => None,
        "match" => Some(false),
        "fullmatch" => Some(true),
        _ => return None,
    };
    let pattern = cached_pattern(interp, pat, 0, anchor).ok()?;
    pattern_is_match(&pattern, func, text)
}

/// `pattern.match(text, pos, endpos)` and `pattern.search(text, pos, endpos)`: what is before `pos`
/// counts for lookbehinds and the like, and the text seems to end at `endpos`.
fn match_between(p: &Rc<Pattern>, name: &str, text: &Text, bounds: &[Option<Value>; 2]) -> R<Value> {
    if name == "fullmatch" {
        return unsupported("pos/endpos");
    }
    let place = |bound: &Option<Value>, default: usize| match bound {
        Some(bound) => Ok(usize::try_from(super::builtins::expect_index(bound)?).unwrap_or(0).min(default)),
        None => Ok(default),
    };
    let length = char_len(text);
    let endpos = place(&bounds[1], length)?;
    let pos = if bounds[0].is_some() { place(&bounds[0], length)? } else { 0 };
    let (start, end) = (super::strindex::byte_offset(text, pos), super::strindex::byte_offset(text, endpos));
    let within = text_span(text, ..end)?;
    if start > end {
        return Ok(Value::None);
    }
    let matcher = for_text(p, text, None)?;
    let found = if name == "search" { matcher.find(within, start)? } else { matcher.find_at(within, start)? };
    let found =
        found.map(|groups| MatchObj { text: text.clone(), groups, pattern: p.clone(), pos, endpos: Some(endpos) });
    Ok(found.map_or(Value::None, make_match))
}

pub fn pattern_method(interp: &mut Interp, p: &Rc<Pattern>, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    let mut args = args.into_iter();
    if matches!(name, "sub" | "subn") {
        return substitute(interp, p, name, args, kw);
    }
    let string = args.next().or_else(|| take_kw(&mut kw, "string"));
    if string.is_none() && matches!(name, "match" | "search" | "fullmatch" | "findall" | "finditer" | "split") {
        return Err(Interp::exc_inexact(ExcKind::TypeError, "missing required argument 'string'"));
    }
    let string = string.unwrap_or(Value::None);
    match name {
        "match" | "search" | "fullmatch" => {
            let bounds =
                [args.next().or_else(|| take_kw(&mut kw, "pos")), args.next().or_else(|| take_kw(&mut kw, "endpos"))];
            no_kw(&kw, name)?;
            let text = text_arg(&string)?;
            if bounds.iter().any(Option::is_some) {
                return match_between(p, name, &text, &bounds);
            }
            let anchor = (name != "search").then_some(name == "fullmatch");
            let matcher = for_text(p, &text, anchor)?;
            let found = capture_match(p, &matcher, &text, 0)?;
            Ok(found.map_or(Value::None, make_match))
        }
        "findall" | "finditer" => {
            no_kw(&kw, name)?;
            if args.len() > 0 {
                return unsupported(format!("{name} pos"));
            }
            let text = text_arg(&string)?;
            if name == "finditer" {
                // Lazily, as CPython does, when no later match can be unsupported.
                if empty_retry_safe(p) {
                    let scan = Box::new(Scan::new(p.clone(), text)?);
                    return Ok(Interp::make_iter(super::interp::Iter::Regex(scan)));
                }
                let items = all_matches(p, &text, 0, make_match)?;
                return Ok(Interp::make_iter(super::interp::Iter::Values(items.into_iter(), "callable_iterator")));
            }
            let groups = p.group_names.len().saturating_sub(1);
            if groups == 0
                && empty_retry_safe(p)
                && let Some(list) = findall_zero_group(p, &text)?
            {
                return Ok(list);
            }
            let empty = Value::str("");
            let items = all_matches(p, &text, 0, |m| match groups {
                0 => m.group(0),
                1 => group_or(&m, 1, &empty),
                n => Value::tuple((1..=n).map(|g| group_or(&m, g, &empty)).collect()),
            })?;
            Ok(Value::list(items))
        }
        "split" => {
            let limit = args.next().or_else(|| take_kw(&mut kw, "maxsplit"));
            no_kw(&kw, name)?;
            let limit = int_arg(limit, "maxsplit")?;
            let text = text_arg(&string)?;
            if limit < 0 {
                return Ok(Value::list(vec![Value::Str(text)]));
            }
            let mut values = Vec::new();
            let mut last = 0;
            for m in all_matches(p, &text, usize::try_from(limit).unwrap_or(usize::MAX), std::convert::identity)? {
                let (start, end) = whole_match(&m)?;
                values.push(Value::str(text_span(&text, last..start)?));
                values.extend((1..m.groups.len()).map(|g| m.group(g)));
                last = end;
            }
            values.push(Value::str(text_span(&text, last..)?));
            Ok(Value::list(values))
        }
        _ => super::builtins::no_method(interp, &Value::Obj(Rc::new(Obj::Pattern(p.clone()))), name),
    }
}

fn text_span(text: &str, range: impl std::slice::SliceIndex<str, Output = str>) -> R<&str> {
    text.get(range).ok_or_else(|| Ex::Unsupported("invalid regex match boundaries".into()))
}

fn cached_find_all_spans(p: &Pattern, text: &Text, fast: &SimpleAscii) -> std::sync::Arc<[(usize, usize)]> {
    type SpanCache = (Text, i64, Text, std::sync::Arc<[(usize, usize)]>);
    thread_local! {
        static CACHE: RefCell<Option<SpanCache>> = const { RefCell::new(None) };
    }
    let Value::Str(source) = &p.source else {
        return std::sync::Arc::from(fast.find_all_spans(text.as_bytes()));
    };
    if text.len() >= 16_384
        && let Some(hit) = CACHE.with_borrow(|slot| {
            slot.as_ref()
                .filter(|(cs, cf, ct, _)| {
                    *cf == p.flags
                        && ct.as_ptr() == text.as_ptr()
                        && ct.len() == text.len()
                        && cs.as_ptr() == source.as_ptr()
                        && cs.len() == source.len()
                })
                .map(|(_, _, _, spans)| std::sync::Arc::clone(spans))
        })
    {
        return hit;
    }
    let spans: std::sync::Arc<[(usize, usize)]> = std::sync::Arc::from(fast.find_all_spans(text.as_bytes()));
    if text.len() >= 16_384 && spans.len() <= 200_000 {
        CACHE.with_borrow_mut(|slot| {
            *slot = Some((source.clone(), p.flags, text.clone(), std::sync::Arc::clone(&spans)));
        });
    }
    spans
}

enum WorkerPred {
    Contains(std::sync::Arc<memchr::memmem::Finder<'static>>, bool),
    Regex(meta::Regex, usize),
    Not(Box<Self>),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
}

impl WorkerPred {
    fn from_match_pred(pred: &MatchPred) -> Option<Self> {
        let mut next_idx = 0_usize;
        Self::build(pred, &mut next_idx)
    }

    fn build(pred: &MatchPred, next_idx: &mut usize) -> Option<Self> {
        Some(match pred {
            MatchPred::Contains(finder, neg) => Self::Contains(std::sync::Arc::clone(finder), *neg),
            MatchPred::Regex { matcher, .. } => match matcher.as_ref() {
                Matcher::Regular(regex, _) | Matcher::SimpleAscii(_, regex, _) | Matcher::AltSpan(_, regex, _) => {
                    let idx = *next_idx;
                    *next_idx = idx.saturating_add(1);
                    Self::Regex(regex.clone(), idx)
                }
                _ => return None,
            },
            MatchPred::Not(inner) => Self::Not(Box::new(Self::build(inner, next_idx)?)),
            MatchPred::And(a, b) => {
                let left = Self::build(a, next_idx)?;
                let right = Self::build(b, next_idx)?;
                Self::And(Box::new(left), Box::new(right))
            }
            MatchPred::Or(a, b) => {
                let left = Self::build(a, next_idx)?;
                let right = Self::build(b, next_idx)?;
                Self::Or(Box::new(left), Box::new(right))
            }
        })
    }

    fn init_caches(&self) -> Vec<meta::Cache> {
        let mut out = Vec::new();
        self.collect_caches(&mut out);
        out
    }

    fn collect_caches(&self, out: &mut Vec<meta::Cache>) {
        match self {
            Self::Contains(..) => {}
            Self::Regex(regex, _) => out.push(regex.create_cache()),
            Self::Not(inner) => inner.collect_caches(out),
            Self::And(a, b) | Self::Or(a, b) => {
                a.collect_caches(out);
                b.collect_caches(out);
            }
        }
    }

    fn matches(&self, text: &str, caches: &mut [meta::Cache]) -> bool {
        match self {
            Self::Contains(finder, neg) => {
                let hit = finder.find(text.as_bytes()).is_some();
                if *neg { !hit } else { hit }
            }
            Self::Regex(regex, idx) => {
                caches.get_mut(*idx).is_some_and(|c| regex.search_half_with(c, &Input::new(text)).is_some())
            }
            Self::Not(inner) => !inner.matches(text, caches),
            Self::And(a, b) => a.matches(text, caches) && b.matches(text, caches),
            Self::Or(a, b) => a.matches(text, caches) || b.matches(text, caches),
        }
    }
}

pub fn findall_filtered(p: &Rc<Pattern>, text: &Text, pred: &mut MatchPred) -> R<Option<Value>> {
    if p.group_names.len() != 1 || !empty_retry_safe(p) {
        return Ok(None);
    }
    let matcher = for_text_cached(p, text, None)?;
    let Matcher::SimpleAscii(fast, _, _) = matcher.as_ref() else {
        return Ok(None);
    };
    if fast.min_len < 1 || (!fast.utf8_safe && !cached_is_ascii(text)) {
        return Ok(None);
    }
    let spans = cached_find_all_spans(p, text, fast);
    if spans.is_empty() {
        return Ok(Some(Value::list(Vec::new())));
    }
    let threads = super::pool::max_threads();
    if spans.len() >= 2048
        && threads > 1
        && let Some(wpred) = WorkerPred::from_match_pred(pred)
    {
        let mut ranges = SmallVec::<[(usize, usize); 8]>::new();
        let step = spans.len().checked_div(threads).unwrap_or(spans.len()).max(512);
        let mut start = 0_usize;
        while start < spans.len() {
            let end = start.saturating_add(step).min(spans.len());
            ranges.push((start, end));
            start = end;
        }
        let all_str: &str = text;
        let kept_chunks = super::pool::parallel_map(&ranges, |&(rs, re)| {
            let mut caches = wpred.init_caches();
            let mut local = Vec::new();
            for &(a, b) in spans.get(rs..re).unwrap_or_default() {
                if let Some(slice) = all_str.get(a..b)
                    && wpred.matches(slice, &mut caches)
                {
                    local.push((a, b));
                }
            }
            local
        });
        let total: usize = kept_chunks.iter().map(Vec::len).sum();
        let mut items = Vec::with_capacity(total);
        for chunk in kept_chunks {
            for (a, b) in chunk {
                items.push(Value::str(text_span(text, a..b)?));
            }
        }
        return Ok(Some(Value::list(items)));
    }
    let mut items = Vec::new();
    for &(start, end) in spans.iter() {
        let slice = text_span(text, start..end)?;
        if pred.matches(slice) {
            items.push(Value::str(slice));
        }
    }
    Ok(Some(Value::list(items)))
}

fn for_text_cached(p: &Pattern, text: &Text, anchor: Option<bool>) -> R<Rc<Matcher>> {
    if p.flags & (ASCII | IGNORECASE) == 0
        && !p.classes
        && let Some((first_key, first)) = p.matchers.borrow().first()
        && *first_key == (Classes::Ascii, anchor)
    {
        return Ok(first.clone());
    }
    let Value::Str(source) = &p.source else { return unsupported("bytes pattern") };
    let text_ascii = cached_is_ascii(text);
    let (classes, has_345) = if p.flags & ASCII != 0 {
        if text_ascii {
            (Classes::Flagged, false)
        } else if p.flags & IGNORECASE != 0 {
            return unsupported("ASCII-only case folding");
        } else {
            (Classes::FlaggedInAny, false)
        }
    } else if !p.classes || text_ascii {
        (Classes::Ascii, false)
    } else {
        let (needed, has_345) = cached_needs_python_words(source, text);
        if needed { (Classes::Python, has_345) } else { (Classes::Engine, false) }
    };
    if classes == Classes::Python && has_345 {
        let mut inline = String::new();
        let _ = leading_flags(source, &mut inline).map_err(Ex::Unsupported)?;
        if p.flags & IGNORECASE != 0 || inline.contains('i') {
            return unsupported("case-folded Unicode word class");
        }
    }
    let key = (classes, anchor);
    {
        let matchers = p.matchers.borrow();
        if let Some((first_key, first)) = matchers.first()
            && *first_key == key
        {
            return Ok(first.clone());
        }
        if let Some((_, matcher)) = matchers.iter().skip(1).find(|(made, _)| *made == key) {
            return Ok(matcher.clone());
        }
    }
    let matcher = Rc::new(compile_source(source, p.flags, classes, anchor)?);
    p.matchers.borrow_mut().push((key, matcher.clone()));
    Ok(matcher)
}

pub enum MatchPred {
    Contains(std::sync::Arc<memchr::memmem::Finder<'static>>, bool),
    Regex { matcher: Rc<Matcher>, cache: Option<Box<meta::Cache>> },
    Not(Box<Self>),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
}

impl MatchPred {
    pub fn contains(needle: &str, negated: bool) -> Self {
        Self::Contains(std::sync::Arc::new(memchr::memmem::Finder::new(needle.as_bytes()).into_owned()), negated)
    }

    pub fn and(a: Self, b: Self) -> Self {
        if a.cost() <= b.cost() { Self::And(Box::new(a), Box::new(b)) } else { Self::And(Box::new(b), Box::new(a)) }
    }

    pub fn or(a: Self, b: Self) -> Self {
        if a.cost() <= b.cost() { Self::Or(Box::new(a), Box::new(b)) } else { Self::Or(Box::new(b), Box::new(a)) }
    }

    pub fn compile_regex(interp: &mut Interp, pat_or_obj: &Value, func: &str, sample_text: &Text) -> Option<Self> {
        let anchor = match func {
            "search" => None,
            "match" => Some(false),
            "fullmatch" => Some(true),
            _ => return None,
        };
        let pattern = match pat_or_obj {
            Value::Str(s) => cached_pattern(interp, s, 0, anchor).ok()?,
            Value::Obj(obj) => match obj.as_ref() {
                Obj::Pattern(p) => p.clone(),
                _ => return None,
            },
            _ => return None,
        };
        let matcher = for_text_cached(&pattern, sample_text, anchor).ok()?;
        let cache = match matcher.as_ref() {
            Matcher::Regular(..) | Matcher::SimpleAscii(..) => matcher.take_cache(),
            _ => None,
        };
        Some(Self::Regex { matcher, cache })
    }

    pub const fn cost(&self) -> u8 {
        match self {
            Self::Contains(..) => 0,
            Self::Not(inner) => inner.cost(),
            Self::And(a, b) | Self::Or(a, b) => {
                let ca = a.cost();
                let cb = b.cost();
                if ca > cb { ca } else { cb }
            }
            Self::Regex { .. } => 2,
        }
    }

    pub fn matches(&mut self, text: &str) -> bool {
        match self {
            Self::Contains(finder, negated) => {
                let hit = finder.find(text.as_bytes()).is_some();
                if *negated { !hit } else { hit }
            }
            Self::Not(inner) => !inner.matches(text),
            Self::And(a, b) => a.matches(text) && b.matches(text),
            Self::Or(a, b) => a.matches(text) || b.matches(text),
            Self::Regex { matcher, cache } => match matcher.as_ref() {
                Matcher::AltSpan(fast, _, _) => fast.find_spans(text.as_bytes(), 0).is_some(),
                Matcher::SimpleAscii(fast, _, _) if fast.utf8_safe || text.is_ascii() => {
                    fast.find(text.as_bytes(), 0).is_some()
                }
                Matcher::Regular(regex, _) | Matcher::SimpleAscii(_, regex, _) => {
                    cache.as_mut().is_some_and(|c| regex.search_half_with(c, &Input::new(text)).is_some())
                }
                _ => false,
            },
        }
    }
}

impl Drop for MatchPred {
    fn drop(&mut self) {
        if let Self::Regex { matcher, cache } = self {
            matcher.return_cache(cache.take());
        }
    }
}

pub fn findall_pattern_for_filter(interp: &mut Interp, pat_or_obj: &Value) -> Option<Rc<Pattern>> {
    match pat_or_obj {
        Value::Str(s) => cached_pattern(interp, s, 0, None).ok(),
        Value::Obj(obj) => match obj.as_ref() {
            Obj::Pattern(p) => Some(p.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn findall_zero_group(p: &Rc<Pattern>, text: &Text) -> R<Option<Value>> {
    let matcher = for_text(p, text, None)?;
    match matcher.as_ref() {
        Matcher::SimpleAscii(fast, _, _) if fast.utf8_safe || text.is_ascii() => {
            let hay = text.as_bytes();
            if fast.min_len >= 1 {
                let spans = fast.find_all_spans(hay);
                let mut items = Vec::with_capacity(spans.len());
                for (start, end) in spans {
                    items.push(Value::str(text_span(text, start..end)?));
                }
                return Ok(Some(Value::list(items)));
            }
            let mut items = Vec::new();
            let mut pos = 0usize;
            let mut must_advance = false;
            while let Some((start, end)) = fast.find(hay, pos) {
                if must_advance && start == pos && end == pos {
                    let Some(ch) = text.get(pos..).and_then(|tail| tail.chars().next()) else { break };
                    pos = pos.saturating_add(ch.len_utf8());
                    must_advance = false;
                } else {
                    items.push(Value::str(text_span(text, start..end)?));
                    pos = end;
                    must_advance = start == end;
                }
            }
            Ok(Some(Value::list(items)))
        }
        Matcher::Regular(regex, _) | Matcher::SimpleAscii(_, regex, _) => {
            let mut cache = matcher.take_cache();
            let mut items = Vec::new();
            let mut pos = 0usize;
            let mut must_advance = false;
            let mut pair = [None; 2];
            let mut result = Ok(());
            if let Some(c) = cache.as_mut() {
                while regex.search_slots_with(c, &Input::new(&**text).span(pos..text.len()), &mut pair).is_some() {
                    let Some((start, end)) = span(&pair) else { break };
                    if must_advance && start == pos && end == pos {
                        let Some(ch) = text.get(pos..).and_then(|tail| tail.chars().next()) else { break };
                        pos = pos.saturating_add(ch.len_utf8());
                        must_advance = false;
                    } else {
                        match text_span(text, start..end) {
                            Ok(slice) => items.push(Value::str(slice)),
                            Err(err) => {
                                result = Err(err);
                                break;
                            }
                        }
                        pos = end;
                        must_advance = start == end;
                    }
                }
            }
            matcher.return_cache(cache);
            result?;
            Ok(Some(Value::list(items)))
        }
        _ => Ok(None),
    }
}

fn substitute_template(p: &Rc<Pattern>, name: &str, text: Text, limit: Option<usize>, parts: &[Part<'_>]) -> R<Value> {
    let Some(limit) = limit else {
        return Ok(if name == "subn" { Value::tuple(vec![Value::Str(text), Value::Int(0)]) } else { Value::Str(text) });
    };
    let mut scan = Scan::new(p.clone(), text.clone())?;
    let mut count = 0usize;
    let mut last = 0usize;
    let mut out = String::new();
    if let Matcher::SimpleAscii(fast, _, _) = scan.matcher.as_ref()
        && scan.ascii
        && empty_retry_safe(p)
    {
        let hay = text.as_bytes();
        let mut pos = 0usize;
        let mut must_advance = false;
        while limit == 0 || count < limit {
            let Some((start, end)) = fast.find(hay, pos) else { break };
            if must_advance && start == pos && end == pos {
                let Some(ch) = text.get(pos..).and_then(|tail| tail.chars().next()) else { break };
                pos = pos.saturating_add(ch.len_utf8());
                must_advance = false;
                continue;
            }
            if count == 0 {
                out.reserve(text.len());
            }
            out.push_str(text_span(&text, last..start)?);
            for part in parts {
                match part {
                    Part::Literal(s) => out.push_str(s),
                    Part::Group(0) => out.push_str(text_span(&text, start..end)?),
                    Part::Group(_) => {}
                }
            }
            last = end;
            pos = end;
            must_advance = start == end;
            count = count.saturating_add(1);
        }
    } else {
        while limit == 0 || count < limit {
            let Some(m) = scan.next_match()? else { break };
            if count == 0 {
                out.reserve(text.len());
            }
            let (start, end) = whole_match(&m)?;
            out.push_str(text_span(&text, last..start)?);
            for part in parts {
                match part {
                    Part::Literal(s) => out.push_str(s),
                    Part::Group(index) => {
                        if let Some((start, end)) = m.groups.get(*index).copied().flatten() {
                            out.push_str(text_span(&text, start..end)?);
                        }
                    }
                }
            }
            last = end;
            count = count.saturating_add(1);
        }
    }
    if count == 0 {
        return Ok(if name == "subn" { Value::tuple(vec![Value::Str(text), Value::Int(0)]) } else { Value::Str(text) });
    }
    out.push_str(text_span(&text, last..)?);
    let result = Value::string(out);
    Ok(if name == "subn" { Value::tuple(vec![result, size_int(count)?]) } else { result })
}

fn substitute(
    interp: &mut Interp,
    p: &Rc<Pattern>,
    name: &str,
    mut args: std::vec::IntoIter<Value>,
    mut kw: Kw,
) -> R<Value> {
    let repl = args.next().or_else(|| take_kw(&mut kw, "repl"));
    let string = args.next().or_else(|| take_kw(&mut kw, "string"));
    let count = args.next().or_else(|| take_kw(&mut kw, "count"));
    no_kw(&kw, name)?;
    let (Some(repl), Some(string)) = (repl, string) else {
        return Err(Interp::exc_inexact(ExcKind::TypeError, "sub() missing required argument"));
    };
    if super::bytearray::of(&repl).is_some() {
        return unsupported("bytes replacement");
    }
    if !matches!(repl, Value::Str(_) | Value::Bytes(_)) && !super::builtins::callable(&repl) {
        return Err(Interp::exc_inexact(ExcKind::TypeError, "decoding to str: need a bytes-like object"));
    }
    // A count of 0 replaces every match; a negative count replaces none.
    let limit = usize::try_from(int_arg(count, "count")?).ok();
    let text = text_arg(&string)?;
    let template = match &repl {
        Value::Str(r) => Some(parse_template(p, r)?),
        Value::Bytes(_) => return unsupported("bytes replacement"),
        _ => None,
    };
    if let Some(parts) = &template {
        return substitute_template(p, name, text, limit, parts);
    }
    let matches = match limit {
        Some(limit) => all_matches(p, &text, limit, std::convert::identity)?,
        None => Vec::new(),
    };
    let count = matches.len();
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for m in matches {
        let (start, end) = whole_match(&m)?;
        out.push_str(text_span(&text, last..start)?);
        let value = interp.call(repl.clone(), vec![make_match(m)], Vec::new())?;
        let Value::Str(s) = value else {
            return Err(Interp::exc_inexact(
                ExcKind::TypeError,
                format!("expected str instance, {} found", value.type_name()),
            ));
        };
        out.push_str(&s);
        last = end;
    }
    out.push_str(text_span(&text, last..)?);
    let result = Value::string(out);
    Ok(if name == "subn" { Value::tuple(vec![result, size_int(count)?]) } else { result })
}

enum Part<'a> {
    Literal(&'a str),
    Group(usize),
}

fn parse_template<'a>(p: &Pattern, mut template: &'a str) -> R<Vec<Part<'a>>> {
    let mut parts = Vec::new();
    while let Some((literal, escaped)) = template.split_once('\\') {
        if !literal.is_empty() {
            parts.push(Part::Literal(literal));
        }
        let mut chars = escaped.chars();
        let letter = chars.next().ok_or_else(|| Ex::Unsupported("bad template escape".into()))?;
        template = chars.as_str();
        let replacement = match letter {
            'n' => "\n",
            't' => "\t",
            'r' => "\r",
            'f' => "\x0c",
            'v' => "\x0b",
            'a' => "\x07",
            'b' => "\x08",
            '\\' => "\\",
            '0' => return unsupported("octal template escape"),
            '1'..='9' | 'g' => {
                let index = template_group(p, letter, &mut template)?;
                if index >= p.group_names.len() {
                    return Err(Interp::exc_inexact(ExcKind::ReError, "invalid group reference"));
                }
                parts.push(Part::Group(index));
                continue;
            }
            letter if letter.is_ascii_alphabetic() => return unsupported("bad template escape"),
            _ => {
                parts.push(Part::Literal("\\"));
                escaped.get(..letter.len_utf8()).unwrap_or_default()
            }
        };
        parts.push(Part::Literal(replacement));
    }
    if !template.is_empty() {
        parts.push(Part::Literal(template));
    }
    Ok(parts)
}

fn template_group(p: &Pattern, letter: char, rest: &mut &str) -> R<usize> {
    if letter == 'g' {
        let Some((name, tail)) = rest.strip_prefix('<').and_then(|value| value.split_once('>')) else {
            return unsupported("bad \\g template");
        };
        *rest = tail;
        return if !name.is_empty() && name.bytes().all(|c| c.is_ascii_digit()) {
            name.parse().map_err(|_| Ex::Unsupported("group index".into()))
        } else {
            p.group_names
                .iter()
                .position(|n| n.as_deref() == Some(name))
                .ok_or_else(|| Ex::Unsupported("unknown group name".into()))
        };
    }
    let mut chars = rest.chars();
    let mut index = letter.to_digit(10).ok_or_else(|| Ex::Unsupported("group index".into()))?;
    if let Some(digit) = chars.next().and_then(|c| c.to_digit(10)) {
        if chars.as_str().starts_with(|c: char| c.is_ascii_digit()) {
            return unsupported("octal template escape");
        }
        index = index.saturating_mul(10).saturating_add(digit);
        *rest = chars.as_str();
    }
    usize::try_from(index).map_err(|_| Ex::Unsupported("group index".into()))
}

fn group_index(m: &MatchObj, g: &Value) -> R<usize> {
    let index = match g {
        Value::Int(i) => usize::try_from(*i).ok(),
        Value::Bool(b) => Some(usize::from(*b)),
        Value::Str(name) => m.pattern.group_names.iter().position(|n| n.as_deref() == Some(name)),
        _ => None,
    };
    index.filter(|&i| i < m.groups.len()).ok_or_else(|| Interp::exc(ExcKind::IndexError, "no such group"))
}

fn group_or(m: &MatchObj, index: usize, default: &Value) -> Value {
    match m.group(index) {
        Value::None => default.clone(),
        value => value,
    }
}

fn size_int(n: usize) -> R<Value> {
    i64::try_from(n).map(Value::Int).map_err(|_| Ex::Unsupported("integer overflow".into()))
}

pub fn match_group(m: &MatchObj, index: &Value) -> R<Value> {
    Ok(m.group(group_index(m, index)?))
}

/// The group that was the last to close.
fn last_group(m: &MatchObj) -> Option<usize> {
    let Value::Str(source) = &m.pattern.source else { return None };
    let ended = || m.groups.iter().enumerate().skip(1).filter_map(|(group, span)| Some((group, (*span)?.1)));
    let end = ended().map(|(_, end)| end).max()?;
    let mut last = ended().filter(|(_, other)| *other == end).map(|(group, _)| group);
    let (first, tied) = (last.next()?, last.next().is_some());
    let looks = ["(?=", "(?!", "(?<"].iter().any(|start| source.contains(start));
    if !tied && !looks {
        return Some(first);
    }
    // Of groups that end in the same place, the one that ends last in the pattern does so in the text.
    let Some(closed) = closing(source, m.pattern.flags & VERBOSE != 0) else {
        mark_unreproducible("the last group of a pattern with groups in what it looks at");
        return None;
    };
    ended().filter(|(_, other)| *other == end).map(|(group, _)| group).max_by_key(|group| closed.get(*group).copied())
}

/// Where each group of a pattern ends in its source, the whole pattern first, unless one is in
/// a lookahead or lookbehind.
fn closing(source: &str, verbose: bool) -> Option<Vec<usize>> {
    let mut groups = vec![usize::MAX];
    // The groups that are open, where the set began and how deep the lookahead or lookbehind is.
    let (mut open, mut set, mut looks) = (Vec::new(), None, None);
    let mut chars = source.char_indices();
    while let Some((at, c)) = chars.next() {
        let rest = chars.as_str();
        match c {
            '\\' => {
                chars.next();
            }
            // A `]` at the start of a set is one of its characters.
            ']' if set.is_some_and(|start| at > start) => set = None,
            _ if set.is_some() => {}
            '[' => set = Some(at.saturating_add(if rest.starts_with('^') { 2 } else { 1 })),
            '#' if verbose => {
                chars.find(|(_, c)| *c == '\n');
            }
            '(' if rest.starts_with('?') && !rest.starts_with("?P<") => {
                looks = looks
                    .or_else(|| ["?=", "?!", "?<"].iter().any(|start| rest.starts_with(start)).then_some(open.len()));
                open.push(None);
            }
            '(' => {
                if looks.is_some() {
                    return None;
                }
                open.push(Some(groups.len()));
                groups.push(usize::MAX);
            }
            ')' => {
                if let Some(Some(group)) = open.pop()
                    && let Some(end) = groups.get_mut(group)
                {
                    *end = at;
                }
                looks = looks.filter(|depth| *depth < open.len());
            }
            _ => {}
        }
    }
    Some(groups)
}

pub fn match_attr(m: &MatchObj, name: &str) -> Option<Value> {
    Some(match name {
        "string" => Value::Str(m.text.clone()),
        "re" => Value::Obj(Rc::new(Obj::Pattern(m.pattern.clone()))),
        "pos" => size_int(m.pos).ok()?,
        "lastindex" => last_group(m).map_or(Value::None, |group| size_int(group).unwrap_or(Value::None)),
        "lastgroup" => {
            let name = last_group(m).and_then(|group| m.pattern.group_names.get(group).cloned().flatten());
            name.map_or(Value::None, Value::Str)
        }
        "endpos" => size_int(m.endpos.unwrap_or_else(|| char_len(&m.text))).ok()?,
        _ => return None,
    })
}

pub fn match_method(m: &MatchObj, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    if name == "__getitem__" {
        arity(&args, 1, 1, name)?;
        return match_group(m, args.first().ok_or_else(missing_argument)?);
    }
    if args.len() > 1 && name != "group" {
        return Err(Interp::exc_inexact(ExcKind::TypeError, format!("{name} expected at most 1 argument")));
    }
    let mut args = args.into_iter();
    let arg = args.next();
    match name {
        "group" => {
            no_kw(&kw, name)?;
            let Some(arg) = arg else { return Ok(m.group(0)) };
            let first = match_group(m, &arg)?;
            if args.len() == 0 {
                return Ok(first);
            }
            let mut out = vec![first];
            for arg in args {
                out.push(match_group(m, &arg)?);
            }
            Ok(Value::tuple(out))
        }
        "groups" | "groupdict" => {
            let default = arg.or_else(|| take_kw(&mut kw, "default")).unwrap_or(Value::None);
            no_kw(&kw, name)?;
            if name == "groups" {
                return Ok(Value::tuple((1..m.groups.len()).map(|g| group_or(m, g, &default)).collect()));
            }
            let items = m.pattern.group_names.iter().enumerate().filter_map(|(g, name)| {
                name.as_ref().map(|name| (Key(Value::Str(name.clone())), group_or(m, g, &default)))
            });
            Ok(Value::dict(items.collect::<Map>()))
        }
        "start" | "end" | "span" => {
            no_kw(&kw, name)?;
            let index = arg.as_ref().map_or(Ok(0), |arg| group_index(m, arg))?;
            let pair = m.groups.get(index).copied().flatten();
            let position = |byte| size_int(m.char_pos(byte));
            let (start, end) = if let Some((start, end)) = pair {
                (position(start)?, position(end)?)
            } else {
                (Value::Int(-1), Value::Int(-1))
            };
            Ok(match name {
                "start" => start,
                "end" => end,
                _ => Value::tuple(vec![start, end]),
            })
        }
        _ => unsupported(format!("Match.{name}")),
    }
}

pub fn pattern_attr(p: &Pattern, name: &str) -> Option<Value> {
    Some(match name {
        "pattern" => p.source.clone(),
        "flags" => Value::Int(p.flags),
        "groups" => size_int(p.group_names.len().saturating_sub(1)).ok()?,
        _ => return None,
    })
}
