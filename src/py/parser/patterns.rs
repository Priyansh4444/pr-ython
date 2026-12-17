//! `match` statements and the patterns of their cases.

use super::{ParseResult, Parser};
use crate::py::ast::{Case, Expr, Name, Pattern, StmtKind, UnaryOp};
use crate::py::attrs::AttrName;
use crate::py::lexer::Tok;
use crate::py::shared::Text;
use crate::py::value::{Value, py_eq};

impl Parser {
    /// A `match` statement, or `None` where the word is a name. Only what follows can tell.
    pub(super) fn match_stmt(&mut self) -> ParseResult<Option<StmtKind>> {
        let start = self.pos;
        self.advance(1);
        if matches!(self.tok(), Tok::Op("=" | "." | "," | ")" | ":") | Tok::Newline) {
            self.pos = start;
            return Ok(None);
        }
        let Ok(subject) = self.star_expressions() else {
            self.pos = start;
            return Ok(None);
        };
        if !(self.eat_op(":") && self.eat(&Tok::Newline) && self.eat(&Tok::Indent) && self.at_case()) {
            self.pos = start;
            return Ok(None);
        }
        if matches!(subject, Expr::Starred(_)) {
            return self.err("invalid subject of a match statement");
        }
        let mut cases: Vec<Case> = Vec::new();
        while !self.eat(&Tok::Dedent) {
            if !self.at_case() {
                return self.err("expected 'case'");
            }
            if cases.last().is_some_and(|case| case.guard.is_none() && irrefutable(&case.pattern)) {
                return self.err("a pattern makes the remaining ones unreachable");
            }
            let (line, spans) = self.logical_line();
            self.advance(1);
            let pattern = self.case_pattern()?;
            bound_names(&pattern).map_err(|message| (line, message))?;
            let guard = self.opt(self.at_kw("if"), |parser| {
                parser.advance(1);
                parser.named_test()
            })?;
            cases.push(Case { line, spans, pattern, guard, body: self.block()? });
        }
        Ok(Some(StmtKind::Match(subject, cases)))
    }

    fn at_case(&self) -> bool {
        matches!(self.tok(), Tok::Name(word) if &**word == "case")
    }

    /// A pattern, or a sequence of them without brackets.
    fn case_pattern(&mut self) -> ParseResult<Pattern> {
        let first = self.part()?;
        if !self.at_op(",") {
            return self.single(first);
        }
        let mut parts = vec![first];
        while self.eat_op(",") && !self.at_op(":") && !self.at_kw("if") {
            parts.push(self.part()?);
        }
        self.sequence(parts)
    }

    fn single(&self, pattern: Pattern) -> ParseResult<Pattern> {
        if matches!(pattern, Pattern::Star(_)) { self.err("a starred pattern outside a sequence") } else { Ok(pattern) }
    }

    fn sequence(&self, parts: Vec<Pattern>) -> ParseResult<Pattern> {
        if parts.iter().filter(|part| matches!(part, Pattern::Star(_))).count() > 1 {
            return self.err("multiple starred expressions in sequence pattern");
        }
        Ok(Pattern::Sequence(parts))
    }

    /// An element of a sequence.
    fn part(&mut self) -> ParseResult<Pattern> {
        if !self.eat_op("*") {
            return self.pattern();
        }
        let name = self.ident()?;
        Ok(Pattern::Star((&*name != "_").then(|| Name::new(name))))
    }

    fn pattern(&mut self) -> ParseResult<Pattern> {
        let first = self.closed_pattern()?;
        let pattern = if self.at_op("|") {
            let mut parts = vec![first];
            while self.eat_op("|") {
                if parts.last().is_some_and(irrefutable) {
                    return self.err("a pattern makes the remaining ones unreachable");
                }
                parts.push(self.closed_pattern()?);
            }
            Pattern::Or(parts)
        } else {
            first
        };
        if !self.eat_kw("as") {
            return Ok(pattern);
        }
        let name = self.ident()?;
        if &*name == "_" {
            return self.err("cannot use '_' as a target");
        }
        Ok(Pattern::Bind(Some(Box::new(pattern)), Name::new(name)))
    }

    fn closed_pattern(&mut self) -> ParseResult<Pattern> {
        if let Some(literal) = self.literal()? {
            return Ok(match literal {
                Expr::Const(value @ (Value::None | Value::Bool(_))) => Pattern::Is(value),
                literal => Pattern::Value(literal),
            });
        }
        if self.eat_op("(") {
            if self.eat_op(")") {
                return Ok(Pattern::Sequence(Vec::new()));
            }
            let first = self.part()?;
            if self.eat_op(")") {
                return self.single(first);
            }
            self.expect_op(",")?;
            let mut parts = vec![first];
            parts.extend(self.items_until(")", Self::part)?);
            return self.sequence(parts);
        }
        if self.eat_op("[") {
            let parts = self.items_until("]", Self::part)?;
            return self.sequence(parts);
        }
        if self.eat_op("{") {
            return self.mapping();
        }
        let name = self.ident()?;
        if !matches!(self.tok(), Tok::Op("." | "(" | "=")) {
            return Ok(if &*name == "_" { Pattern::Any } else { Pattern::Bind(None, Name::new(name)) });
        }
        let value = self.attributes(name)?;
        if self.eat_op("(") {
            return self.class(value);
        }
        if matches!(value, Expr::Name(_)) { self.err("invalid pattern") } else { Ok(Pattern::Value(value)) }
    }

    /// `name`, and the attributes that follow it.
    fn attributes(&mut self, name: Text) -> ParseResult<Expr> {
        let mut value = Expr::Name(Name::new(name));
        while self.eat_op(".") {
            value = Expr::Attr(Box::new(value), Box::new(AttrName::new(self.ident()?)));
        }
        Ok(value)
    }

    /// A number, string, `None`, `True` or `False`, if there is one.
    fn literal(&mut self) -> ParseResult<Option<Expr>> {
        if matches!(self.tok(), Tok::Str(_)) {
            let text = self.strings()?;
            return if matches!(text, Expr::Const(_)) { Ok(Some(text)) } else { self.err("an f-string in a pattern") };
        }
        let negative = self.eat_op("-");
        let value = match self.tok().clone() {
            Tok::Int(value) => Value::Int(if negative { value.saturating_neg() } else { value }),
            Tok::Float(value) => Value::Float(if negative { -value } else { value }),
            Tok::BigInt(value) => Value::BigInt(value),
            _ if negative => return self.err("patterns may only match literals and attribute lookups"),
            Tok::Name(word) if &*word == "None" => Value::None,
            Tok::Name(word) if matches!(&*word, "True" | "False") => Value::Bool(&*word == "True"),
            _ => return Ok(None),
        };
        self.advance(1);
        if self.at_op("+") || self.at_op("-") {
            return self.err("complex numbers are unsupported");
        }
        let folded = !matches!(value, Value::BigInt(_));
        let value = Expr::Const(value);
        Ok(Some(if negative && !folded { Expr::Unary(UnaryOp::Neg, Box::new(value)) } else { value }))
    }

    /// The rest of `{key: pattern, **rest}`.
    fn mapping(&mut self) -> ParseResult<Pattern> {
        let mut items: Vec<(Expr, Pattern)> = Vec::new();
        let mut rest = None;
        while !self.eat_op("}") {
            if self.eat_op("**") {
                let name = self.ident()?;
                if &*name == "_" {
                    return self.err("invalid syntax");
                }
                rest = Some(Name::new(name));
                self.eat_op(",");
                self.expect_op("}")?;
                break;
            }
            let key = if let Some(literal) = self.literal()? {
                literal
            } else {
                let name = self.ident()?;
                self.attributes(name)?
            };
            let repeated = |known: &Expr| matches!((known, &key), (Expr::Const(a), Expr::Const(b)) if py_eq(a, b));
            if matches!(key, Expr::Name(_)) || items.iter().any(|(known, _)| repeated(known)) {
                return self.err("mapping pattern keys may only match literals and attribute lookups, each once");
            }
            self.expect_op(":")?;
            items.push((key, self.pattern()?));
            if !self.eat_op(",") {
                self.expect_op("}")?;
                break;
            }
        }
        Ok(Pattern::Mapping(items, rest))
    }

    /// The rest of `class(pattern, name=pattern)`.
    fn class(&mut self, class: Expr) -> ParseResult<Pattern> {
        let (mut positional, mut keywords) = (Vec::new(), Vec::<(Text, Pattern)>::new());
        while !self.eat_op(")") {
            if let Some(name) = self.name_before("=") {
                self.advance(2);
                if keywords.iter().any(|(known, _)| *known == name) {
                    return self.err("attribute name repeated in class pattern");
                }
                keywords.push((name, self.pattern()?));
            } else if keywords.is_empty() {
                positional.push(self.pattern()?);
            } else {
                return self.err("positional patterns follow keyword patterns");
            }
            if !self.eat_op(",") {
                self.expect_op(")")?;
                break;
            }
        }
        Ok(Pattern::Class(class, positional, keywords))
    }
}

/// Whether everything matches.
fn irrefutable(pattern: &Pattern) -> bool {
    match pattern {
        Pattern::Any | Pattern::Bind(None, _) => true,
        Pattern::Bind(Some(inner), _) => irrefutable(inner),
        Pattern::Or(parts) => parts.last().is_some_and(irrefutable),
        _ => false,
    }
}

/// The names a pattern binds, sorted. It must bind each once, whichever alternative matches.
fn bound_names(pattern: &Pattern) -> Result<Vec<&Text>, String> {
    let mut names: Vec<&Text> = pattern.name().map(|name| &name.id).into_iter().collect();
    match pattern {
        Pattern::Bind(Some(inner), _) => names.extend(bound_names(inner)?),
        Pattern::Or(parts) => {
            let mut parts = parts.iter().map(bound_names);
            names = parts.next().unwrap_or_else(|| Ok(Vec::new()))?;
            for part in parts {
                if part? != names {
                    return Err("alternative patterns bind different names".into());
                }
            }
        }
        Pattern::Sequence(parts) => {
            for part in parts {
                names.extend(bound_names(part)?);
            }
        }
        Pattern::Mapping(items, _) => {
            for (_, part) in items {
                names.extend(bound_names(part)?);
            }
        }
        Pattern::Class(_, positional, keywords) => {
            for part in positional.iter().chain(keywords.iter().map(|(_, part)| part)) {
                names.extend(bound_names(part)?);
            }
        }
        Pattern::Bind(None, _) | Pattern::Any | Pattern::Value(_) | Pattern::Is(_) | Pattern::Star(_) => {}
    }
    names.sort();
    let count = names.len();
    names.dedup();
    if names.len() == count { Ok(names) } else { Err("multiple assignments to a name in pattern".into()) }
}
