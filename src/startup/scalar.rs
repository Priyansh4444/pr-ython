//! A bounded scalar evaluator. The caller must discard the entire buffer on a miss.

#[derive(Clone, Copy)]
enum Scalar<'a> {
    Integer(i64),
    Text(&'a [u8]),
    Constant(&'a [u8]),
}

impl Scalar<'_> {
    const fn integer(self) -> Option<i64> {
        if let Self::Integer(n) = self { Some(n) } else { None }
    }
}

struct Output<'a> {
    buffer: &'a mut [u8],
    used: usize,
}

impl Output<'_> {
    fn byte(&mut self, byte: u8) -> Option<()> {
        *self.buffer.get_mut(self.used)? = byte;
        self.used = self.used.checked_add(1)?;
        Some(())
    }

    fn write(&mut self, value: Scalar<'_>) -> Option<()> {
        match value {
            Scalar::Text(bytes) | Scalar::Constant(bytes) => {
                for &byte in bytes {
                    self.byte(byte)?;
                }
            }
            Scalar::Integer(n) => {
                if n < 0 {
                    self.byte(b'-')?;
                }
                let mut magnitude = n.unsigned_abs();
                let start = self.used;
                loop {
                    let digit = u8::try_from(magnitude % 10).ok()?;
                    self.byte(b'0'.checked_add(digit)?)?;
                    magnitude /= 10;
                    if magnitude == 0 {
                        break;
                    }
                }
                self.buffer.get_mut(start..self.used)?.reverse();
            }
        }
        Some(())
    }
}

struct Parser<'a> {
    rest: &'a [u8],
    bindings: [Option<(&'a [u8], Scalar<'a>)>; 8],
}

impl<'a> Parser<'a> {
    const fn spaces(&mut self) {
        while let [b' ' | b'\t', tail @ ..] = self.rest {
            self.rest = tail;
        }
    }

    const fn take(&mut self, byte: u8) -> bool {
        if let [first, tail @ ..] = self.rest
            && *first == byte
        {
            self.rest = tail;
            return true;
        }
        false
    }

    fn name(&mut self) -> Option<&'a [u8]> {
        let head = self.rest.first()?;
        if !head.is_ascii_alphabetic() && *head != b'_' {
            return None;
        }
        let len = self.rest.iter().take_while(|&&b| b.is_ascii_alphanumeric() || b == b'_').count();
        let (name, tail) = self.rest.split_at_checked(len)?;
        self.rest = tail;
        Some(name)
    }

    fn atom(&mut self, depth: u8) -> Option<Scalar<'a>> {
        self.spaces();
        match *self.rest.first()? {
            b'(' => {
                self.rest = self.rest.get(1..)?;
                let value = self.expr(1, depth.checked_sub(1)?)?;
                self.take(b')').then_some(value)
            }
            sign @ (b'+' | b'-') => {
                self.rest = self.rest.get(1..)?;
                let n = self.atom(depth.checked_sub(1)?)?.integer()?;
                Some(Scalar::Integer(if sign == b'-' { n.checked_neg()? } else { n }))
            }
            quote @ (b'\'' | b'"') => {
                let rest = self.rest.get(1..)?;
                let len = rest.iter().position(|&b| b == quote || b == b'\\' || !(b' '..=b'~').contains(&b))?;
                let (text, rest) = rest.split_at_checked(len)?;
                self.rest = rest;
                self.take(quote).then_some(Scalar::Text(text))
            }
            b'0'..=b'9' => {
                if self.take(b'0') {
                    return Some(Scalar::Integer(0));
                }
                let mut n = 0i64;
                while let [digit @ b'0'..=b'9', tail @ ..] = self.rest {
                    n = n.checked_mul(10)?.checked_add(i64::from(digit.checked_sub(b'0')?))?;
                    self.rest = tail;
                }
                Some(Scalar::Integer(n))
            }
            _ => {
                let name = self.name()?;
                if matches!(name, b"True" | b"False" | b"None") {
                    return Some(Scalar::Constant(name));
                }
                self.bindings.iter().flatten().find(|(key, _)| same(key, name)).map(|&(_, value)| value)
            }
        }
    }

    fn expr(&mut self, min: u8, depth: u8) -> Option<Scalar<'a>> {
        let mut left = self.atom(depth)?;
        loop {
            self.spaces();
            let Some((&op, tail)) = self.rest.split_first() else { break };
            let precedence = match op {
                b'+' | b'-' => 1u8,
                b'*' => 2,
                _ => break,
            };
            if precedence < min {
                break;
            }
            self.rest = tail;
            let a = left.integer()?;
            let b = self.expr(precedence.checked_add(1)?, depth.checked_sub(1)?)?.integer()?;
            left = Scalar::Integer(match op {
                b'+' => a.checked_add(b)?,
                b'-' => a.checked_sub(b)?,
                _ => a.checked_mul(b)?,
            });
        }
        Some(left)
    }

    fn statement(&mut self, out: &mut Output<'_>) -> Option<()> {
        let name = self.name()?;
        self.spaces();
        if name == b"print" {
            if !self.take(b'(') {
                return None;
            }
            self.spaces();
            let mut first = true;
            while !self.take(b')') {
                if !first {
                    out.byte(b' ')?;
                }
                out.write(self.expr(1, 12)?)?;
                first = false;
                if !self.take(b',') {
                    if !self.take(b')') {
                        return None;
                    }
                    break;
                }
                self.spaces();
            }
            return out.byte(b'\n');
        }
        if !self.take(b'=') || reserved(name) {
            return None;
        }
        let value = self.expr(1, 12)?;
        let slot = self.bindings.iter_mut().find(|entry| entry.is_none_or(|(key, _)| same(key, name)))?;
        *slot = Some((name, value));
        Some(())
    }
}

pub fn same(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len() && left.iter().zip(right).all(|(a, b)| a == b)
}

fn reserved(name: &[u8]) -> bool {
    matches!(
        name,
        b"False"
            | b"None"
            | b"True"
            | b"__debug__"
            | b"and"
            | b"as"
            | b"assert"
            | b"async"
            | b"await"
            | b"break"
            | b"class"
            | b"continue"
            | b"def"
            | b"del"
            | b"elif"
            | b"else"
            | b"except"
            | b"finally"
            | b"for"
            | b"from"
            | b"global"
            | b"if"
            | b"import"
            | b"in"
            | b"is"
            | b"lambda"
            | b"nonlocal"
            | b"not"
            | b"or"
            | b"pass"
            | b"raise"
            | b"return"
            | b"try"
            | b"while"
            | b"with"
            | b"yield"
            | b"type"
            | b"match"
            | b"case"
    )
}

/// Evaluate a whole command before committing any output.
pub fn render(code: &[u8], output: &mut [u8]) -> Option<usize> {
    if code.len() > 4096 {
        return None;
    }
    let mut parser = Parser { rest: code, bindings: [None; 8] };
    let mut out = Output { buffer: output, used: 0 };
    while !parser.rest.is_empty() {
        if parser.take(b'\n') {
            continue;
        }
        parser.statement(&mut out)?;
        parser.spaces();
        if parser.take(b';') {
            parser.spaces();
        } else if !parser.rest.is_empty() && !parser.take(b'\n') {
            return None;
        }
    }
    Some(out.used)
}
