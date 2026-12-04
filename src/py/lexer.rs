//! Tokenize Python source, including indentation, implicit line joining and string prefixes.

use std::rc::Rc;

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Name(Rc<str>),
    Int(i64),
    Float(f64),
    Str(StrTok),
    Op(&'static str),
    Newline,
    Indent,
    Dedent,
    Eof,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StrTok {
    Text(String),
    Bytes(Vec<u8>),
    /// Raw body of an f-string; `raw` records an `r` prefix.
    Format { body: String, raw: bool, line: u32 },
}

#[derive(Debug, Clone)]
pub struct Token {
    pub tok: Tok,
    pub line: u32,
}

pub type LexResult<T> = Result<T, (u32, String)>;

const OPS: [&str; 47] = [
    "**=", "//=", ">>=", "<<=", "...", "->", ":=", "**", "//", "<<", ">>", "<=", ">=", "==", "!=",
    "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "@=", "+", "-", "*", "/", "%", "@", "<", ">",
    "=", ".", ",", ":", ";", "(", ")", "[", "]", "{", "}", "&", "|", "^", "~",
];

pub fn tokenize(source: &str) -> LexResult<Vec<Token>> {
    let mut lexer = Lexer {
        src: source.as_bytes(),
        text: source,
        pos: 0,
        line: 1,
        tokens: Vec::new(),
        indents: vec![0],
        depth: 0,
    };
    lexer.run()?;
    Ok(lexer.tokens)
}

struct Lexer<'a> {
    src: &'a [u8],
    text: &'a str,
    pos: usize,
    line: u32,
    tokens: Vec<Token>,
    indents: Vec<usize>,
    depth: usize,
}

impl Lexer<'_> {
    fn err<T>(&self, message: impl Into<String>) -> LexResult<T> {
        Err((self.line, message.into()))
    }

    fn push(&mut self, tok: Tok) {
        self.tokens.push(Token {
            tok,
            line: self.line,
        });
    }

    fn peek(&self, offset: usize) -> u8 {
        self.src.get(self.pos + offset).copied().unwrap_or(0)
    }

    fn run(&mut self) -> LexResult<()> {
        let mut at_line_start = true;
        if self.text.starts_with('\u{feff}') {
            self.pos = 3;
        }
        loop {
            if at_line_start && self.depth == 0 {
                at_line_start = false;
                // Measure indentation; skip blank and comment-only lines entirely.
                let mut column = 0usize;
                let mut scan = self.pos;
                loop {
                    match self.src.get(scan) {
                        Some(b' ') => column += 1,
                        Some(b'\t') => column = (column / 8 + 1) * 8,
                        Some(b'\x0c') => column = 0,
                        _ => break,
                    }
                    scan += 1;
                }
                match self.src.get(scan) {
                    None => {
                        self.pos = scan;
                        break;
                    }
                    Some(b'\n') | Some(b'#') | Some(b'\r') => {
                        self.pos = scan;
                        // Leave the comment/newline for the main loop with no NEWLINE token.
                        while self.pos < self.src.len() && self.src[self.pos] != b'\n' {
                            self.pos += 1;
                        }
                        if self.pos < self.src.len() {
                            self.pos += 1;
                            self.line += 1;
                        }
                        at_line_start = true;
                        continue;
                    }
                    Some(b'\\') if matches!(self.src.get(scan + 1), Some(b'\n')) => {
                        return self.err("line continuation at line start is unsupported");
                    }
                    _ => {}
                }
                self.pos = scan;
                let current = *self.indents.last().unwrap();
                if column > current {
                    self.indents.push(column);
                    self.push(Tok::Indent);
                } else {
                    while column < *self.indents.last().unwrap() {
                        self.indents.pop();
                        self.push(Tok::Dedent);
                    }
                    if column != *self.indents.last().unwrap() {
                        return self.err("unindent does not match any outer indentation level");
                    }
                }
            }
            let Some(&c) = self.src.get(self.pos) else {
                break;
            };
            match c {
                b' ' | b'\t' | b'\x0c' | b'\r' => self.pos += 1,
                b'#' => {
                    while self.pos < self.src.len() && self.src[self.pos] != b'\n' {
                        self.pos += 1;
                    }
                }
                b'\\' => {
                    let mut next = self.pos + 1;
                    if self.src.get(next) == Some(&b'\r') {
                        next += 1;
                    }
                    if self.src.get(next) != Some(&b'\n') {
                        return self.err("unexpected character after line continuation");
                    }
                    self.pos = next + 1;
                    self.line += 1;
                }
                b'\n' => {
                    if self.depth == 0 {
                        self.push(Tok::Newline);
                        at_line_start = true;
                    }
                    self.pos += 1;
                    self.line += 1;
                }
                b'0'..=b'9' => self.number()?,
                b'.' if self.peek(1).is_ascii_digit() => self.number()?,
                b'"' | b'\'' => self.string(String::new())?,
                c if c.is_ascii_alphabetic() || c == b'_' || c >= 0x80 => {
                    let start = self.pos;
                    while let Some(ch) = self.text[self.pos..].chars().next() {
                        if ch.is_alphanumeric() || ch == '_' {
                            self.pos += ch.len_utf8();
                        } else {
                            break;
                        }
                    }
                    if self.pos == start {
                        return self.err("invalid character in source");
                    }
                    let word = &self.text[start..self.pos];
                    if matches!(self.peek(0), b'"' | b'\'')
                        && word.len() <= 2
                        && word
                            .bytes()
                            .all(|b| matches!(b.to_ascii_lowercase(), b'r' | b'b' | b'f' | b'u'))
                    {
                        self.string(word.to_ascii_lowercase())?;
                    } else {
                        self.push(Tok::Name(Rc::from(word)));
                    }
                }
                _ => {
                    let rest = &self.text[self.pos..];
                    let Some(op) = OPS.iter().find(|op| rest.starts_with(**op)) else {
                        return self.err(format!(
                            "invalid character {:?}",
                            rest.chars().next().unwrap()
                        ));
                    };
                    match *op {
                        "(" | "[" | "{" => self.depth += 1,
                        ")" | "]" | "}" => self.depth = self.depth.saturating_sub(1),
                        _ => {}
                    }
                    self.pos += op.len();
                    self.push(Tok::Op(op));
                }
            }
        }
        if self.depth != 0 {
            return self.err("unexpected EOF in multi-line statement");
        }
        if !matches!(
            self.tokens.last().map(|t| &t.tok),
            None | Some(Tok::Newline) | Some(Tok::Dedent)
        ) {
            self.push(Tok::Newline);
        }
        while self.indents.len() > 1 {
            self.indents.pop();
            self.push(Tok::Dedent);
        }
        self.push(Tok::Eof);
        Ok(())
    }

    fn number(&mut self) -> LexResult<()> {
        let start = self.pos;
        let rest = &self.src[self.pos..];
        if rest.len() > 1 && rest[0] == b'0' && matches!(rest[1] | 0x20, b'x' | b'o' | b'b') {
            let radix = match rest[1] | 0x20 {
                b'x' => 16,
                b'o' => 8,
                _ => 2,
            };
            self.pos += 2;
            let digits_start = self.pos;
            while self.pos < self.src.len()
                && (self.src[self.pos].is_ascii_alphanumeric() || self.src[self.pos] == b'_')
            {
                self.pos += 1;
            }
            let digits: String = self.text[digits_start..self.pos]
                .chars()
                .filter(|&c| c != '_')
                .collect();
            return match i64::from_str_radix(&digits, radix) {
                Ok(value) => {
                    self.push(Tok::Int(value));
                    Ok(())
                }
                Err(_) => self.err("integer literal outside the native range"),
            };
        }
        let mut is_float = false;
        while self.pos < self.src.len() {
            let c = self.src[self.pos];
            if c.is_ascii_digit() || c == b'_' {
                self.pos += 1;
            } else if c == b'.' && !is_float {
                is_float = true;
                self.pos += 1;
            } else if (c | 0x20) == b'e' {
                let mut next = self.pos + 1;
                if matches!(self.src.get(next), Some(b'+' | b'-')) {
                    next += 1;
                }
                if !self.src.get(next).is_some_and(u8::is_ascii_digit) {
                    break;
                }
                is_float = true;
                self.pos = next;
                while self.pos < self.src.len()
                    && (self.src[self.pos].is_ascii_digit() || self.src[self.pos] == b'_')
                {
                    self.pos += 1;
                }
                break;
            } else {
                break;
            }
        }
        if matches!(self.peek(0) | 0x20, b'j') || self.peek(0).is_ascii_alphabetic() {
            return self.err("unsupported numeric literal");
        }
        let text: String = self.text[start..self.pos]
            .chars()
            .filter(|&c| c != '_')
            .collect();
        if is_float {
            let value: f64 = text.parse().map_err(|_| (self.line, "bad float".to_string()))?;
            self.push(Tok::Float(value));
        } else {
            if text.len() > 1 && text.starts_with('0') && text.bytes().any(|b| b != b'0') {
                return self.err("leading zeros in decimal integer literals are not permitted");
            }
            match text.parse::<i64>() {
                Ok(value) => self.push(Tok::Int(value)),
                Err(_) => return self.err("integer literal outside the native range"),
            }
        }
        Ok(())
    }

    fn string(&mut self, prefix: String) -> LexResult<()> {
        let raw = prefix.contains('r');
        let bytes = prefix.contains('b');
        let format = prefix.contains('f');
        if (bytes && format) || prefix == "ur" || prefix == "ru" {
            return self.err("invalid string prefix");
        }
        let quote = self.src[self.pos];
        let triple = self.peek(1) == quote && self.peek(2) == quote;
        let quote_len = if triple { 3 } else { 1 };
        self.pos += quote_len;
        let start_line = self.line;
        let body_start = self.pos;
        let is_end = |lexer: &Self| {
            if triple {
                lexer.peek(0) == quote && lexer.peek(1) == quote && lexer.peek(2) == quote
            } else {
                lexer.peek(0) == quote
            }
        };
        let mut brace_depth = 0usize;
        loop {
            if self.pos >= self.src.len() {
                return self.err("unterminated string literal");
            }
            if brace_depth == 0 && is_end(self) {
                break;
            }
            let c = self.src[self.pos];
            match c {
                b'\\' => {
                    if self.peek(1) == b'\n' {
                        self.line += 1;
                    }
                    self.pos += 2;
                    continue;
                }
                b'\n' => {
                    if !triple && brace_depth == 0 {
                        return self.err("unterminated string literal");
                    }
                    self.line += 1;
                }
                b'{' if format => {
                    if brace_depth == 0 && self.peek(1) == b'{' {
                        self.pos += 2;
                        continue;
                    }
                    brace_depth += 1;
                }
                b'}' if format => {
                    if brace_depth == 0 && self.peek(1) == b'}' {
                        self.pos += 2;
                        continue;
                    }
                    brace_depth = brace_depth.saturating_sub(1);
                }
                b'"' | b'\'' if format && brace_depth > 0 => {
                    // A nested literal inside a replacement field.
                    let nested = c;
                    let nested_triple = self.peek(1) == nested && self.peek(2) == nested;
                    let len = if nested_triple { 3 } else { 1 };
                    self.pos += len;
                    loop {
                        if self.pos >= self.src.len() {
                            return self.err("unterminated string literal");
                        }
                        let d = self.src[self.pos];
                        if d == b'\\' {
                            self.pos += 2;
                            continue;
                        }
                        if d == b'\n' {
                            self.line += 1;
                        }
                        if d == nested
                            && (!nested_triple
                                || (self.peek(1) == nested && self.peek(2) == nested))
                        {
                            self.pos += len;
                            break;
                        }
                        self.pos += 1;
                    }
                    continue;
                }
                _ => {}
            }
            self.pos += 1;
        }
        let body = &self.text[body_start..self.pos];
        self.pos += quote_len;
        let tok = if format {
            StrTok::Format {
                body: body.to_string(),
                raw,
                line: start_line,
            }
        } else if bytes {
            if !body.is_ascii() {
                return self.err("bytes can only contain ASCII literal characters");
            }
            let text = if raw {
                body.to_string()
            } else {
                unescape(body, true, start_line).map_err(|m| (self.line, m))?
            };
            StrTok::Bytes(text.chars().map(|c| c as u32 as u8).collect())
        } else if raw {
            StrTok::Text(body.to_string())
        } else {
            StrTok::Text(unescape(body, false, start_line).map_err(|m| (self.line, m))?)
        };
        self.tokens.push(Token {
            tok: Tok::Str(tok),
            line: start_line,
        });
        Ok(())
    }
}

thread_local! {
    static WARNINGS: std::cell::RefCell<Vec<(u32, char)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Invalid escape sequences seen since the last call, as (line, character).
pub fn take_warnings() -> Vec<(u32, char)> {
    WARNINGS.with(|w| std::mem::take(&mut *w.borrow_mut()))
}

/// Process Python escape sequences. Bytes literals map `\xhh` to code points below 256.
/// Invalid escapes are kept verbatim and recorded as SyntaxWarnings.
pub fn unescape(body: &str, bytes: bool, line: u32) -> Result<String, String> {
    if !body.contains('\\') {
        return Ok(body.replace("\r\n", "\n"));
    }
    let mut line = line;
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\n' {
            line += 1;
        }
        if c == '\r' && chars.peek() == Some(&'\n') {
            continue;
        }
        if c != '\\' {
            out.push(c);
            continue;
        }
        let Some(e) = chars.next() else {
            out.push('\\');
            break;
        };
        match e {
            '\n' => line += 1,
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
            }
            '\\' => out.push('\\'),
            '\'' => out.push('\''),
            '"' => out.push('"'),
            'a' => out.push('\x07'),
            'b' => out.push('\x08'),
            'f' => out.push('\x0c'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'v' => out.push('\x0b'),
            '0'..='7' => {
                let mut value = e.to_digit(8).unwrap();
                for _ in 0..2 {
                    match chars.peek().and_then(|c| c.to_digit(8)) {
                        Some(d) => {
                            value = value * 8 + d;
                            chars.next();
                        }
                        None => break,
                    }
                }
                if value > 0o377 {
                    return Err("octal escape sequence out of range".into());
                }
                if bytes {
                    out.push(char::from_u32(value & 0xff).unwrap());
                } else {
                    out.push(char::from_u32(value).ok_or("invalid octal escape")?);
                }
            }
            'x' | 'u' | 'U' if !(bytes && e != 'x') => {
                let count = match e {
                    'x' => 2,
                    'u' => 4,
                    _ => 8,
                };
                let mut value = 0u32;
                for _ in 0..count {
                    let digit = chars
                        .next()
                        .and_then(|c| c.to_digit(16))
                        .ok_or("truncated escape sequence")?;
                    value = value * 16 + digit;
                }
                let ch = char::from_u32(value).ok_or("unsupported surrogate escape")?;
                out.push(ch);
            }
            'N' if !bytes => return Err("named unicode escapes are unsupported".into()),
            other => {
                WARNINGS.with(|w| w.borrow_mut().push((line, other)));
                out.push('\\');
                out.push(other);
            }
        }
    }
    Ok(out)
}
