//! Tokenize Python source, including indentation, implicit line joining and string prefixes.

use super::attrs::intern;
use super::shared::Text;
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Name(Text),
    Int(i64),
    BigInt(Rc<num_bigint::BigInt>),
    Float(f64),
    Str(StrTok),
    Op(&'static str),
    Newline,
    Indent,
    Dedent,
    Eof,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StrTok {
    Text(String),
    Bytes(Vec<u8>),
    /// Raw body of an f-string; `raw` records an `r` prefix.
    Format {
        body: String,
        raw: bool,
        line: u32,
    },
}

#[derive(Debug, Clone)]
pub struct Token {
    pub tok: Tok,
    pub line: u32,
    /// Whether `tok` is a name that Python reserves.
    pub keyword: bool,
}

pub type LexResult<T> = Result<T, (u32, String)>;

pub fn is_keyword(name: &str) -> bool {
    matches!(
        name,
        "False"
            | "None"
            | "True"
            | "and"
            | "as"
            | "assert"
            | "async"
            | "await"
            | "break"
            | "class"
            | "continue"
            | "def"
            | "del"
            | "elif"
            | "else"
            | "except"
            | "finally"
            | "for"
            | "from"
            | "global"
            | "if"
            | "import"
            | "in"
            | "is"
            | "lambda"
            | "nonlocal"
            | "not"
            | "or"
            | "pass"
            | "raise"
            | "return"
            | "try"
            | "while"
            | "with"
            | "yield"
    )
}

/// The longest operator these three characters start with.
#[rustfmt::skip]
const fn operator_text(start: (u8, u8, u8)) -> Option<&'static str> {
    Some(match start {
        (b'*', b'*', b'=') => "**=",
        (b'/', b'/', b'=') => "//=",
        (b'>', b'>', b'=') => ">>=",
        (b'<', b'<', b'=') => "<<=",
        (b'.', b'.', b'.') => "...",
        (b'-', b'>', _) => "->",
        (b':', b'=', _) => ":=",
        (b'*', b'*', _) => "**",
        (b'/', b'/', _) => "//",
        (b'<', b'<', _) => "<<",
        (b'>', b'>', _) => ">>",
        (b'<', b'=', _) => "<=",
        (b'>', b'=', _) => ">=",
        (b'=', b'=', _) => "==",
        (b'!', b'=', _) => "!=",
        (b'+', b'=', _) => "+=",
        (b'-', b'=', _) => "-=",
        (b'*', b'=', _) => "*=",
        (b'/', b'=', _) => "/=",
        (b'%', b'=', _) => "%=",
        (b'&', b'=', _) => "&=",
        (b'|', b'=', _) => "|=",
        (b'^', b'=', _) => "^=",
        (b'@', b'=', _) => "@=",
        (b'+', ..) => "+",
        (b'-', ..) => "-",
        (b'*', ..) => "*",
        (b'/', ..) => "/",
        (b'%', ..) => "%",
        (b'@', ..) => "@",
        (b'<', ..) => "<",
        (b'>', ..) => ">",
        (b'=', ..) => "=",
        (b'.', ..) => ".",
        (b',', ..) => ",",
        (b':', ..) => ":",
        (b';', ..) => ";",
        (b'(', ..) => "(",
        (b')', ..) => ")",
        (b'[', ..) => "[",
        (b']', ..) => "]",
        (b'{', ..) => "{",
        (b'}', ..) => "}",
        (b'&', ..) => "&",
        (b'|', ..) => "|",
        (b'^', ..) => "^",
        (b'~', ..) => "~",
        _ => return None,
    })
}

/// Whether an underscore in `digits` is not between two of them.
fn stray_underscore(digits: &str) -> bool {
    digits.starts_with('_') || digits.ends_with('_') || digits.contains("__")
}

pub fn tokenize(source: &str) -> LexResult<Vec<Token>> {
    tokenize_at(source, 1)
}

/// The tokens of a source whose lines count from `line`.
pub fn tokenize_at(source: &str, line: u32) -> LexResult<Vec<Token>> {
    let mut lexer = Lexer { line, ..Lexer::new(source) };
    lexer.run(|_, _| {})?;
    Ok(lexer.tokens)
}

/// Observe token boundaries on a single line. Parsing a program needs no offset table.
pub fn tokenize_with(source: &str, mut observe: impl FnMut(std::ops::Range<usize>)) -> LexResult<Vec<Token>> {
    let mut lexer = Lexer::new(source);
    lexer.run(|before, after| observe(source.len().saturating_sub(before)..source.len().saturating_sub(after)))?;
    Ok(lexer.tokens)
}

/// Where a lexer gave up.
pub struct Stop {
    /// The start of the token it was reading.
    pub start: usize,
    /// What it had not read.
    pub rest: usize,
    pub line: u32,
}

/// The tokens before the first error, and where that is.
pub fn tokenize_until(source: &str, mut observe: impl FnMut(std::ops::Range<usize>)) -> (Vec<Token>, Option<Stop>) {
    let mut lexer = Lexer::new(source);
    let place = |rest: usize| source.len().saturating_sub(rest);
    let failed = lexer.run(|before, after| observe(place(before)..place(after))).is_err();
    let stop = Stop { start: place(lexer.start), rest: place(lexer.rest.len()), line: lexer.line };
    (lexer.tokens, failed.then_some(stop))
}

struct Lexer<'a> {
    rest: &'a str,
    line: u32,
    tokens: Vec<Token>,
    indents: Vec<usize>,
    depth: usize,
    /// How much was left to read where the last token starts.
    start: usize,
}

impl<'a> Lexer<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            rest: source.strip_prefix('\u{feff}').unwrap_or(source),
            line: 1,
            tokens: Vec::new(),
            indents: vec![0],
            depth: 0,
            start: 0,
        }
    }

    fn err<T>(&self, message: impl Into<String>) -> LexResult<T> {
        Err((self.line, message.into()))
    }

    fn push(&mut self, tok: Tok) {
        self.tokens.push(Token { tok, line: self.line, keyword: false });
    }

    fn peek(&self, offset: usize) -> u8 {
        self.rest.as_bytes().get(offset).copied().unwrap_or(0)
    }

    /// Consume `n` bytes and return them.
    fn take(&mut self, n: usize) -> &'a str {
        let (head, tail) = self.rest.split_at_checked(n).unwrap_or((self.rest, ""));
        self.rest = tail;
        head
    }

    fn take_while(&mut self, keep: impl Fn(char) -> bool) -> &'a str {
        let n = self.rest.find(|c: char| !keep(c)).unwrap_or(self.rest.len());
        self.take(n)
    }

    const fn newline(&mut self) {
        self.line = self.line.saturating_add(1);
    }

    fn skip_line(&mut self) {
        self.take_while(|c| c != '\n');
        if !self.take(1).is_empty() {
            self.newline();
        }
    }

    fn run(&mut self, mut observe: impl FnMut(usize, usize)) -> LexResult<()> {
        let mut at_line_start = true;
        loop {
            if at_line_start && self.depth == 0 {
                at_line_start = false;
                match self.indentation()? {
                    Some(true) => {}
                    Some(false) => {
                        at_line_start = true;
                        continue;
                    }
                    None => break,
                }
            }
            let Some(c) = self.rest.chars().next() else { break };
            let before = self.rest.len();
            self.start = before;
            let count = self.tokens.len();
            match c {
                ' ' | '\t' | '\x0c' | '\r' => {
                    self.take(1);
                }
                '#' => {
                    self.take_while(|c| c != '\n');
                }
                '\\' => {
                    let skip = if self.peek(1) == b'\r' { 2 } else { 1 };
                    if self.rest.as_bytes().get(skip) != Some(&b'\n') {
                        return self.err("unexpected character after line continuation");
                    }
                    self.take(skip.saturating_add(1));
                    self.newline();
                    if self.rest.is_empty() {
                        return self.err("unexpected end after line continuation");
                    }
                }
                '\n' => {
                    if self.depth == 0 {
                        self.push(Tok::Newline);
                        at_line_start = true;
                    }
                    self.take(1);
                    self.newline();
                }
                '0'..='9' => self.number()?,
                '.' if self.peek(1).is_ascii_digit() => self.number()?,
                '"' | '\'' => self.string("")?,
                c if c.is_alphabetic() || c == '_' => self.word()?,
                _ => self.operator()?,
            }
            if count != self.tokens.len() {
                observe(before, self.rest.len());
            }
        }
        if self.depth != 0 {
            return self.err("unexpected EOF in multi-line statement");
        }
        if !matches!(self.tokens.last().map(|t| &t.tok), None | Some(Tok::Newline | Tok::Dedent)) {
            self.push(Tok::Newline);
        }
        while self.indents.len() > 1 {
            self.indents.pop();
            self.push(Tok::Dedent);
        }
        self.push(Tok::Eof);
        Ok(())
    }

    /// Emit INDENT/DEDENT tokens. `Some(false)` means the line was blank, `None` means EOF.
    fn indentation(&mut self) -> LexResult<Option<bool>> {
        let mut column = 0usize;
        let text = self.take_while(|c| matches!(c, ' ' | '\t' | '\x0c'));
        for c in text.chars() {
            column = match c {
                ' ' => column.saturating_add(1),
                '\t' => column.saturating_add(8) & !7,
                _ => 0,
            };
        }
        match self.peek(0) {
            0 if self.rest.is_empty() => return Ok(None),
            b'\n' | b'#' | b'\r' => {
                self.skip_line();
                return Ok(Some(false));
            }
            b'\\' if self.peek(1) == b'\n' => return self.err("line continuation at line start is unsupported"),
            _ => {}
        }
        let current = self.indents.last().copied().unwrap_or(0);
        if column > current {
            self.indents.push(column);
            self.push(Tok::Indent);
            return Ok(Some(true));
        }
        while column < self.indents.last().copied().unwrap_or(0) {
            self.indents.pop();
            self.push(Tok::Dedent);
        }
        if self.indents.last() != Some(&column) {
            return self.err("unindent does not match any outer indentation level");
        }
        Ok(Some(true))
    }

    fn word(&mut self) -> LexResult<()> {
        let word = self.take_while(|c| c.is_alphanumeric() || c == '_');
        // CPython treats this as a compile-time constant and rejects bindings
        // even in unreachable code. Defer before any statement can run.
        if word == "__debug__" {
            return self.err("__debug__ requires CPython's compile-time checks");
        }
        let is_prefix =
            word.len() <= 2 && word.bytes().all(|b| matches!(b.to_ascii_lowercase(), b'r' | b'b' | b'f' | b'u'));
        if is_prefix && matches!(self.peek(0), b'"' | b'\'') {
            return self.string(&word.to_ascii_lowercase());
        }
        self.tokens.push(Token { tok: Tok::Name(intern(word)), line: self.line, keyword: is_keyword(word) });
        Ok(())
    }

    fn operator(&mut self) -> LexResult<()> {
        let Some(op) = operator_text((self.peek(0), self.peek(1), self.peek(2))) else {
            let c = self.rest.chars().next().unwrap_or_default();
            return self.err(format!("invalid character {c:?}"));
        };
        match op {
            "(" | "[" | "{" => self.depth = self.depth.saturating_add(1),
            ")" | "]" | "}" => self.depth = self.depth.saturating_sub(1),
            _ => {}
        }
        self.take(op.len());
        self.push(Tok::Op(op));
        Ok(())
    }

    fn integer(&mut self, digits: &str, radix: u32) -> LexResult<()> {
        if let Ok(value) = i64::from_str_radix(digits, radix) {
            self.push(Tok::Int(value));
        } else if let Ok(super::value::Value::BigInt(value)) = super::bigint::parse(digits, radix, false) {
            self.push(Tok::BigInt(value));
        } else {
            return self.err("invalid or oversized integer literal");
        }
        Ok(())
    }

    fn number(&mut self) -> LexResult<()> {
        let radix = match (self.peek(0), self.peek(1) | 0x20) {
            (b'0', b'x') => 16,
            (b'0', b'o') => 8,
            (b'0', b'b') => 2,
            _ => 10,
        };
        if radix != 10 {
            self.take(2);
            let digits = self.take_while(|c| c.is_ascii_alphanumeric() || c == '_');
            if stray_underscore(digits.strip_prefix('_').unwrap_or(digits)) {
                return self.err("invalid underscore in a number");
            }
            return self.integer(&digits.replace('_', ""), radix);
        }
        let start = self.rest;
        let mut is_float = false;
        self.take_while(|c| c.is_ascii_digit() || c == '_');
        if self.peek(0) == b'.' {
            is_float = true;
            self.take(1);
            self.take_while(|c| c.is_ascii_digit() || c == '_');
        }
        if self.peek(0) | 0x20 == b'e' {
            let sign = usize::from(matches!(self.peek(1), b'+' | b'-'));
            if self.rest.as_bytes().get(sign.saturating_add(1)).is_some_and(u8::is_ascii_digit) {
                is_float = true;
                self.take(sign.saturating_add(1));
                self.take_while(|c| c.is_ascii_digit() || c == '_');
            }
        }
        if self.peek(0).is_ascii_alphabetic() {
            return self.err("unsupported numeric literal");
        }
        let len = start.len().saturating_sub(self.rest.len());
        let text = start.get(..len).unwrap_or_default();
        if text.split(['.', 'e', 'E', '+', '-']).any(stray_underscore) {
            return self.err("invalid underscore in a number");
        }
        let text = text.replace('_', "");
        if is_float {
            let value = text.parse().map_err(|_| (self.line, "bad float".to_string()))?;
            self.push(Tok::Float(value));
            return Ok(());
        }
        if text.len() > 1 && text.starts_with('0') && text.bytes().any(|b| b != b'0') {
            return self.err("leading zeros in decimal integer literals are not permitted");
        }
        self.integer(&text, 10)
    }

    fn string(&mut self, prefix: &str) -> LexResult<()> {
        let raw = prefix.contains('r');
        let bytes = prefix.contains('b');
        let format = prefix.contains('f');
        if !matches!(prefix, "" | "r" | "b" | "f" | "u" | "br" | "rb" | "fr" | "rf") {
            return self.err("invalid string prefix");
        }
        let quote = self.peek(0);
        let quote_len = if self.peek(1) == quote && self.peek(2) == quote { 3 } else { 1 };
        self.take(quote_len);
        let start_line = self.line;
        let body_start = self.rest;
        self.string_body(quote, quote_len, format)?;
        let len = body_start.len().saturating_sub(self.rest.len());
        let body = body_start.get(..len).unwrap_or_default();
        self.take(quote_len);
        let tok = if format {
            StrTok::Format { body: body.to_string(), raw, line: start_line }
        } else if bytes {
            if !body.is_ascii() {
                return self.err("bytes can only contain ASCII literal characters");
            }
            let text =
                if raw { body.to_string() } else { unescape(body, true, start_line).map_err(|m| (self.line, m))? };
            StrTok::Bytes(text.chars().filter_map(|c| u8::try_from(u32::from(c)).ok()).collect())
        } else if raw {
            StrTok::Text(body.to_string())
        } else {
            StrTok::Text(unescape(body, false, start_line).map_err(|m| (self.line, m))?)
        };
        self.tokens.push(Token { tok: Tok::Str(tok), line: start_line, keyword: false });
        Ok(())
    }

    fn at_quote(&self, quote: u8, len: usize) -> bool {
        self.peek(0) == quote && (len == 1 || (self.peek(1) == quote && self.peek(2) == quote))
    }

    /// Advance to the closing quote, tracking f-string replacement fields.
    fn string_body(&mut self, quote: u8, quote_len: usize, format: bool) -> LexResult<()> {
        let mut braces = 0usize;
        loop {
            let plain = |&byte: &u8| match byte {
                b'\\' | b'\n' => false,
                b'{' | b'}' | b'"' | b'\'' if format => false,
                _ => byte != quote,
            };
            self.take(self.rest.bytes().take_while(plain).count());
            if self.rest.is_empty() {
                return self.err("unterminated string literal");
            }
            if braces == 0 && self.at_quote(quote, quote_len) {
                return Ok(());
            }
            let c = self.peek(0);
            match c {
                b'\\' => {
                    if self.peek(1) == b'\n' {
                        self.newline();
                    }
                    self.take_char_pair();
                    continue;
                }
                b'\n' if quote_len == 1 && braces == 0 => return self.err("unterminated string literal"),
                b'\n' => self.newline(),
                b'{' | b'}' if format && braces == 0 && self.peek(1) == c => {
                    self.take(2);
                    continue;
                }
                b'{' if format => braces = braces.saturating_add(1),
                b'}' if format => braces = braces.saturating_sub(1),
                b'"' | b'\'' if format && braces > 0 => {
                    let len = if self.peek(1) == c && self.peek(2) == c { 3 } else { 1 };
                    self.take(len);
                    self.string_body(c, len, false)?;
                    self.take(len);
                    continue;
                }
                _ => {}
            }
            self.take_char();
        }
    }

    fn take_char(&mut self) {
        let n = self.rest.chars().next().map_or(1, char::len_utf8);
        self.take(n);
    }

    fn take_char_pair(&mut self) {
        self.take_char();
        self.take_char();
    }
}

thread_local! {
    static WARNINGS: RefCell<Vec<(u32, char)>> = const { RefCell::new(Vec::new()) };
}

/// Invalid escape sequences seen since the last call, as (line, character).
pub fn take_warnings() -> Vec<(u32, char)> {
    WARNINGS.with(|w| std::mem::take(&mut *w.borrow_mut()))
}

fn hex_digits(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, count: usize) -> Result<u32, String> {
    let mut value = 0u32;
    for _ in 0..count {
        let d = chars.next().and_then(|c| c.to_digit(16)).ok_or("truncated escape sequence")?;
        value = value.checked_mul(16).and_then(|v| v.checked_add(d)).ok_or("escape out of range")?;
    }
    Ok(value)
}

/// Process Python escape sequences. Bytes literals map `\xhh` to code points below 256.
/// Invalid escapes are kept verbatim and recorded as `SyntaxWarnings`.
pub fn unescape(body: &str, bytes: bool, mut line: u32) -> Result<String, String> {
    if !body.contains('\\') {
        return Ok(body.replace("\r\n", "\n"));
    }
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\n' => line = line.saturating_add(1),
            '\r' if chars.peek() == Some(&'\n') => continue,
            '\\' => {}
            _ => {
                out.push(c);
                continue;
            }
        }
        if c == '\n' {
            out.push(c);
            continue;
        }
        let Some(e) = chars.next() else {
            out.push('\\');
            break;
        };
        let simple = match e {
            '\n' => {
                line = line.saturating_add(1);
                continue;
            }
            '\r' => {
                chars.next_if_eq(&'\n');
                continue;
            }
            '\\' | '\'' | '"' => e,
            'a' => '\x07',
            'b' => '\x08',
            'f' => '\x0c',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'v' => '\x0b',
            '0'..='7' => {
                let mut value = e.to_digit(8).unwrap_or(0);
                for _ in 0..2 {
                    let Some(d) = chars.peek().and_then(|c| c.to_digit(8)) else { break };
                    chars.next();
                    value = value.saturating_mul(8).saturating_add(d);
                }
                if value > 0o377 {
                    return Err("octal escape sequence out of range".into());
                }
                char::from_u32(value).ok_or("invalid octal escape")?
            }
            'x' | 'u' | 'U' if !bytes || e == 'x' => {
                let count = match e {
                    'x' => 2,
                    'u' => 4,
                    _ => 8,
                };
                let value = hex_digits(&mut chars, count)?;
                char::from_u32(value).ok_or("unsupported surrogate escape")?
            }
            'N' if !bytes => return Err("named unicode escapes are unsupported".into()),
            other => {
                WARNINGS.with(|w| w.borrow_mut().push((line, other)));
                out.push('\\');
                other
            }
        };
        out.push(simple);
    }
    Ok(out)
}
