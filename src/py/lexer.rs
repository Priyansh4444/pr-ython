//! Tokenize Python source, including indentation, implicit line joining and string prefixes.

use super::ast::Later;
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
    /// The line break and the block of a function that is parsed when it is called.
    Later(Later),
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

const fn in_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || !byte.is_ascii()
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

/// The tokens of a module of `CPython`'s library, without the bodies of most functions that are
/// not in others.
pub fn tokenize_library(source: &str, line: u32) -> LexResult<Vec<Token>> {
    let mut lexer = Lexer { line, length: source.len(), ..Lexer::new(source) };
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
    /// The columns of the blocks around, with tabs that reach the next multiple of 8 and with tabs
    /// as wide as a space. They have to agree on what belongs together.
    indents: Vec<(usize, usize)>,
    depth: usize,
    /// How much was left to read where the last token starts.
    start: usize,
    /// The length of the source if bodies of functions can be left out, or 0.
    length: usize,
    /// How far the function is indented whose body is not left out.
    whole: Option<usize>,
}

impl<'a> Lexer<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            rest: source.strip_prefix('\u{feff}').unwrap_or(source),
            line: 1,
            tokens: Vec::new(),
            indents: vec![(0, 0)],
            depth: 0,
            start: 0,
            length: 0,
            whole: None,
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

    /// Goes to the end of the line.
    fn pass_comment(&mut self) {
        self.take(self.rest.find('\n').unwrap_or(self.rest.len()));
    }

    /// Takes the bytes that `keep` is true for, which no part of a longer character may be alone.
    fn take_bytes(&mut self, keep: impl Fn(u8) -> bool) -> &'a str {
        let count = self.rest.bytes().position(|byte| !keep(byte)).unwrap_or(self.rest.len());
        self.take(count)
    }

    fn skip_line(&mut self) {
        self.pass_comment();
        if !self.take(1).is_empty() {
            self.newline();
        }
    }

    fn run(&mut self, mut observe: impl FnMut(usize, usize)) -> LexResult<()> {
        let mut at_line_start = true;
        let mut first = 0;
        loop {
            if at_line_start && self.depth == 0 {
                at_line_start = false;
                match self.indentation()? {
                    Some(true) => first = self.tokens.len(),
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
                '#' => self.pass_comment(),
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
                '\n' if self.length != 0 && self.depth == 0 && self.skip_body(first) => at_line_start = true,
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
        if !matches!(self.tokens.last().map(|t| &t.tok), None | Some(Tok::Newline | Tok::Dedent | Tok::Later(_))) {
            self.push(Tok::Newline);
        }
        while self.indents.len() > 1 {
            self.indents.pop();
            self.push(Tok::Dedent);
        }
        self.push(Tok::Eof);
        Ok(())
    }

    /// Leaves out the block after the line that ends here, if that begins with the token `first` and
    /// defines a function that can wait for its body.
    fn skip_body(&mut self, first: usize) -> bool {
        let header = self.tokens.get(first..).unwrap_or_default();
        let [Token { tok: Tok::Name(word), .. }, .., Token { tok: Tok::Op(":"), .. }] = header else { return false };
        let (column, _) = self.indents.last().copied().unwrap_or_default();
        if &**word != "def" || self.whole.is_some_and(|whole| column > whole) {
            return false;
        }
        let (rest, line) = (self.rest, self.line);
        self.take(1);
        self.newline();
        let (start, first_line) = (self.length.saturating_sub(self.rest.len()), self.line);
        if self.pass_block(column).is_none() {
            (self.rest, self.line) = (rest, line);
            self.whole = Some(column);
            return false;
        }
        self.whole = None;
        let range = start..self.length.saturating_sub(self.rest.len());
        let tok = Tok::Later(Later { range, line: first_line });
        self.tokens.push(Token { tok, line, keyword: false });
        true
    }

    /// Goes to the next line that is indented no further than `column`. `None` if something in the
    /// block has to be known before the function is called, or is not understood.
    fn pass_block(&mut self, column: usize) -> Option<()> {
        let mut empty = true;
        loop {
            let indent = self.rest.bytes().take_while(|byte| *byte == b' ').count();
            match self.rest.as_bytes().get(indent) {
                None => break,
                Some(b'\n' | b'#') => {
                    self.skip_line();
                    continue;
                }
                Some(b'\r' | b'\t' | b'\x0c' | b'\\') => return None,
                Some(_) if indent <= column => break,
                Some(_) => {}
            }
            self.take(indent);
            self.pass_line()?;
            empty = false;
        }
        (!empty).then_some(())
    }

    /// Goes past a logical line.
    fn pass_line(&mut self) -> Option<()> {
        let mut depth = 0usize;
        loop {
            let byte = self.rest.bytes().next();
            match byte {
                None => return (depth == 0).then_some(()),
                Some(b'\n') => {
                    self.take(1);
                    self.newline();
                    if depth == 0 {
                        return Some(());
                    }
                }
                Some(b'#') => self.pass_comment(),
                Some(b'\\') => {
                    if self.peek(1) != b'\n' {
                        return None;
                    }
                    self.take(2);
                    self.newline();
                }
                Some(b'(' | b'[' | b'{') => {
                    self.take(1);
                    depth = depth.checked_add(1)?;
                }
                Some(b')' | b']' | b'}') => {
                    self.take(1);
                    depth = depth.checked_sub(1)?;
                }
                Some(b'"' | b'\'') => self.pass_string(false)?,
                Some(byte) if in_word(byte) => {
                    let word = self.take_bytes(in_word);
                    if matches!(self.peek(0), b'"' | b'\'') {
                        self.pass_string(word.contains(['f', 'F', 't', 'T']))?;
                    } else if matches!(
                        word,
                        "yield" | "import" | "global" | "nonlocal" | "async" | "await" | "__class__"
                    ) {
                        return None;
                    }
                }
                Some(_) => {
                    self.take(1);
                }
            }
        }
    }

    fn pass_string(&mut self, format: bool) -> Option<()> {
        let quote = self.peek(0);
        let len = if self.peek(1) == quote && self.peek(2) == quote { 3 } else { 1 };
        self.take(len);
        self.string_body(quote, len, format).ok()?;
        self.take(len);
        Some(())
    }

    /// Emit INDENT/DEDENT tokens. `Some(false)` means the line was blank, `None` means EOF.
    fn indentation(&mut self) -> LexResult<Option<bool>> {
        let (mut column, mut narrow) = (0usize, 0usize);
        let text = self.take_bytes(|byte| matches!(byte, b' ' | b'\t' | b'\x0c'));
        for byte in text.bytes() {
            (column, narrow) = match byte {
                b' ' => (column.saturating_add(1), narrow.saturating_add(1)),
                b'\t' => (column.saturating_add(8) & !7, narrow.saturating_add(1)),
                _ => (0, 0),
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
        let (current, around) = self.indents.last().copied().unwrap_or_default();
        if column > current && narrow > around {
            self.indents.push((column, narrow));
            self.push(Tok::Indent);
            return Ok(Some(true));
        }
        while self.indents.last().is_some_and(|(open, _)| column < *open) {
            self.indents.pop();
            self.push(Tok::Dedent);
        }
        if self.indents.last() != Some(&(column, narrow)) {
            return self.err("the indentation matches no block around");
        }
        Ok(Some(true))
    }

    fn word(&mut self) -> LexResult<()> {
        // All bytes of a character that is not ASCII count here.
        let text = self.rest;
        let mut word = self.take_bytes(in_word);
        if !word.is_ascii() {
            self.rest = text;
            word = self.take_while(|c| c.is_alphanumeric() || c == '_');
        }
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
            let plain = |byte: u8| match byte {
                b'\\' | b'\n' => false,
                b'{' | b'}' | b'"' | b'\'' if format => false,
                _ => byte != quote,
            };
            self.take_bytes(plain);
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

/// Bodies of functions that are read later have the tokens they have in the whole source.
#[test]
fn bodies_left_out_have_the_same_tokens() -> Result<(), Box<dyn std::error::Error>> {
    let find = "import os; print(os.path.dirname(os.__file__))";
    let output = std::process::Command::new("python3").args(["-c", find]).output()?;
    let (mut files, mut bodies) = (0, 0);
    for entry in std::fs::read_dir(String::from_utf8(output.stdout)?.trim())? {
        let path = entry?.path();
        if path.extension().is_none_or(|extension| extension != "py") {
            continue;
        }
        let source = crate::read_source(&path)?;
        let whole = tokenize_at(&source, 7);
        let mut joined = Vec::new();
        let parts = tokenize_library(&source, 7);
        for token in parts.unwrap_or_default() {
            let Tok::Later(later) = &token.tok else {
                joined.push((token.tok, token.line));
                continue;
            };
            joined.push((Tok::Newline, token.line));
            let body = source.get(later.range.clone()).ok_or("a place outside the source")?;
            let Ok(body) = tokenize_at(body, later.line) else { break };
            joined.extend(body.into_iter().filter(|token| token.tok != Tok::Eof).map(|token| (token.tok, token.line)));
            bodies += 1;
        }
        let Ok(whole) = whole else { continue };
        // The end of a block is on the line after it, or on that of the next statement.
        let mut pairs = whole.iter().zip(&joined);
        let differ = pairs.position(|(a, (tok, line))| a.tok != *tok || a.line != *line && *tok != Tok::Dedent);
        if whole.len() != joined.len() || differ.is_some() {
            let line = differ.and_then(|at| whole.get(at)).map(|token| token.line);
            return Err(format!("{}: line {line:?}", path.display()).into());
        }
        files += 1;
    }
    if files < 100 || bodies < 1000 { Err(format!("only {bodies} bodies in {files} files").into()) } else { Ok(()) }
}
