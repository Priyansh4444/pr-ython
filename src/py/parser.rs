//! Recursive-descent parser for the supported Python grammar.
//! Anything outside the subset is a parse error, which routes the program to `CPython`.

use super::ast::{
    Arg, BinOp, Body, ClassDef, CmpOp, Comp, CompFor, CompKind, ExceptClause, Expr, FPart, FuncDef, Later, Module,
    Name, Param, ScopeInfo, Stmt, StmtKind, UnaryOp,
};
use super::attrs::AttrName;
use super::lexer::{StrTok, Tok, Token, is_keyword, tokenize, tokenize_at, tokenize_library, unescape};
use super::shared::{Shared, Text};
use super::value::Value;
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

mod patterns;

pub type ParseResult<T> = Result<T, (u32, String)>;

const AUG_OPS: [(&str, BinOp); 12] = [
    ("+=", BinOp::Add),
    ("-=", BinOp::Sub),
    ("*=", BinOp::Mul),
    ("/=", BinOp::Div),
    ("//=", BinOp::FloorDiv),
    ("%=", BinOp::Mod),
    ("**=", BinOp::Pow),
    ("<<=", BinOp::LShift),
    (">>=", BinOp::RShift),
    ("&=", BinOp::BitAnd),
    ("|=", BinOp::BitOr),
    ("^=", BinOp::BitXor),
];

pub fn parse_module(source: &str) -> ParseResult<Module> {
    parse_module_at(source, 1, false, "")
}

/// Parses a source whose lines count from `line`. Of `CPython`'s library, most functions get their
/// bodies later. Relative imports are from `package`.
pub fn parse_module_at(source: &str, line: u32, library: bool, package: &str) -> ParseResult<Module> {
    let mut parser = Parser::new(if library { tokenize_library(source, line)? } else { tokenize_at(source, line)? });
    parser.package = package.to_string();
    let mut body = Vec::new();
    while !parser.at(&Tok::Eof) {
        if !parser.eat(&Tok::Newline) {
            parser.statement(&mut body)?;
        }
    }
    Ok(Module { body })
}

/// The statements that a function was left without, given the source of its module.
pub fn parse_body(source: &str, later: &Later) -> ParseResult<Vec<Stmt>> {
    let source = source.get(later.range.clone()).ok_or_else(|| (later.line, "no such place".to_string()))?;
    let mut parser = Parser::new(tokenize_at(source, later.line)?);
    parser.in_function = true;
    let body = parser.indented()?;
    if parser.yields || !parser.at(&Tok::Eof) { parser.err("not the body of a function") } else { Ok(body) }
}

/// How many of the tokens can begin a program, or the expression in a replacement field.
pub fn reach(tokens: &[Token], field: bool) -> usize {
    let mut parser = Parser::new(tokens.to_vec());
    let mut body = Vec::new();
    if field {
        let _ = parser.star_expressions();
        return parser.pos;
    }
    while parser.pos < tokens.len() && (parser.eat(&Tok::Newline) || parser.statement(&mut body).is_ok()) {}
    parser.pos
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    end: Token,
    locations: Option<Box<Locations>>,
    /// Whether a `yield` here belongs to a function, and whether there was one in the statement.
    in_function: bool,
    yields: bool,
    /// Whether one of the function may run code when its generator is given up.
    notices: bool,
    /// The package that the module is in or that it is, if any.
    package: String,
}

/// Whether `CPython` warns that a literal is not subscriptable, or not with such an index.
const fn never_indexed(expr: &Expr, index: &Expr) -> bool {
    match expr {
        Expr::Const(Value::Str(_) | Value::Bytes(_)) | Expr::Tuple(_) | Expr::List(_) | Expr::FStr(_) => match index {
            Expr::Const(index) => !matches!(index, Value::Int(_) | Value::BigInt(_) | Value::Bool(_)),
            Expr::Tuple(_) | Expr::List(_) | Expr::Set(_) | Expr::Dict(_) | Expr::FStr(_) | Expr::Lambda(_) => true,
            _ => false,
        },
        Expr::Const(_) | Expr::Set(_) | Expr::Lambda(_) => true,
        _ => false,
    }
}

/// Only populated when reparsing a failed line for a traceback.
#[derive(Default)]
struct Locations {
    tokens: Vec<Range<usize>>,
    sites: Vec<Site>,
    test: Option<Range<usize>>,
}

pub struct Site {
    pub expression: Range<usize>,
    pub operator: Range<usize>,
}

/// A source line parsed by itself.
pub struct Line {
    pub statements: Vec<StmtKind>,
    pub sites: Vec<Site>,
    /// How many of the sites are in the first statement.
    pub first: usize,
    /// The condition of its `assert`.
    pub test: Option<Range<usize>>,
    /// Every identifier, with where it stands.
    pub names: Vec<(Text, Range<usize>)>,
    /// The texts of its f-strings, whose expressions have no sites.
    pub formats: Vec<String>,
}

/// `None` unless the line is one or more complete statements, or the header of an `if`,
/// `while`, `for` or `with`.
pub fn parse_line(text: &str) -> Option<Line> {
    let mut locations = Box::<Locations>::default();
    let header = text.ends_with(':').then(|| format!("{text} pass"));
    let tokens =
        super::lexer::tokenize_with(header.as_deref().unwrap_or(text), |range| locations.tokens.push(range)).ok()?;
    let (mut names, mut formats) = (Vec::new(), Vec::new());
    for (token, range) in tokens.iter().zip(&locations.tokens) {
        match &token.tok {
            Tok::Name(name) if !token.keyword => names.push((name.clone(), range.clone())),
            Tok::Str(StrTok::Format { body, .. }) => formats.push(body.clone()),
            _ => {}
        }
    }
    let mut parser = Parser::new(tokens);
    parser.locations = Some(locations);
    parser.in_function = true;
    let (mut statements, mut first) = (Vec::new(), None);
    if matches!(parser.tok(), Tok::Name(word) if matches!(&**word, "if" | "while" | "for" | "with")) {
        let mut body = Vec::new();
        parser.statement(&mut body).ok()?;
        statements.extend(body.into_iter().map(|statement| statement.kind));
    } else {
        loop {
            statements.push(parser.small_statement().ok()?);
            first = first.or_else(|| parser.locations.as_ref().map(|locations| locations.sites.len()));
            if !parser.eat_op(";") || parser.at(&Tok::Newline) {
                break;
            }
        }
        if !parser.eat(&Tok::Newline) {
            return None;
        }
    }
    let Locations { sites, test, .. } = *parser.locations.take()?;
    parser.at(&Tok::Eof).then_some(Line { statements, sites, first: first.unwrap_or_default(), test, names, formats })
}

/// How tightly a binary operator binds, and what it does. `**` is read with its operands.
fn binary_operator(text: &str) -> Option<(u8, BinOp)> {
    Some(match text {
        "|" => (0, BinOp::BitOr),
        "^" => (1, BinOp::BitXor),
        "&" => (2, BinOp::BitAnd),
        "<<" => (3, BinOp::LShift),
        ">>" => (3, BinOp::RShift),
        "+" => (4, BinOp::Add),
        "-" => (4, BinOp::Sub),
        "*" => (5, BinOp::Mul),
        "//" => (5, BinOp::FloorDiv),
        "/" => (5, BinOp::Div),
        "%" => (5, BinOp::Mod),
        "@" => (5, BinOp::MatMul),
        _ => return None,
    })
}

/// Compares short texts without calling out to `memcmp`, which costs more than they do.
fn same(left: &str, right: &str) -> bool {
    left.len() == right.len() && left.bytes().zip(right.bytes()).all(|(a, b)| a == b)
}

/// Whether an `except` clause may catch the `GeneratorExit` that giving up a generator raises at its
/// `yield`. A name that is not capitalized may stand for any exception.
pub(super) fn notices_exit(handler: &ExceptClause) -> bool {
    let other = |kind: &Expr| {
        let name = match kind {
            Expr::Name(name) => &name.id,
            Expr::Attr(_, name) => &name.id,
            _ => return false,
        };
        name.starts_with(|c: char| c.is_ascii_uppercase()) && !matches!(&**name, "BaseException" | "GeneratorExit")
    };
    match &handler.kind {
        None => true,
        Some(Expr::Tuple(kinds)) => !kinds.iter().all(other),
        Some(kind) => !other(kind),
    }
}

fn boxed(e: Expr) -> Box<Expr> {
    Box::new(e)
}

/// `sys.path` where the program adds to it or looks for an entry, and cannot see all of it.
fn search_path(expr: Expr) -> Expr {
    match expr {
        Expr::Attr(object, name)
            if &*name.id == "path" && matches!(&*object, Expr::Name(object) if &*object.id == "sys") =>
        {
            Expr::Attr(object, Box::new(AttrName::new(super::imports::SEARCH_PATH.into())))
        }
        other => other,
    }
}

/// `vars(object)` or `object.__dict__` where the program only looks at it for a moment, so that a
/// copy does. Elsewhere it could change the object through it, or see later changes.
fn snapshot(expr: Expr) -> Expr {
    let snapshot = |object, name: &str| Expr::Attr(object, Box::new(AttrName::new(name.into())));
    match expr {
        Expr::Attr(object, name) if &*name.id == "__dict__" => snapshot(object, super::attrs::DICT_SNAPSHOT),
        Expr::Attr(object, name) if &*name.id == "__members__" => snapshot(object, super::attrs::MEMBERS_SNAPSHOT),
        Expr::Call(function, mut args, line) => match (&*function, args.as_slice()) {
            (Expr::Name(name), [Arg::Pos(_)]) if &*name.id == "vars" => match args.pop() {
                Some(Arg::Pos(object)) => snapshot(boxed(object), super::attrs::VARS_SNAPSHOT),
                _ => Expr::Call(function, args, line),
            },
            _ => Expr::Call(function, args, line),
        },
        other => other,
    }
}

/// Whether a call only looks at its arguments while it runs.
fn only_reads(function: &Expr) -> bool {
    match function {
        Expr::Name(name) => {
            matches!(&*name.id, "dict" | "len" | "list" | "print" | "repr" | "set" | "sorted" | "str" | "tuple")
        }
        Expr::Attr(object, name) => {
            matches!(&*name.id, "dumps" | "dump") && matches!(&**object, Expr::Name(name) if &*name.id == "json")
        }
        _ => false,
    }
}

fn snapshots(function: &Expr, args: Vec<Arg>) -> Vec<Arg> {
    let reads = only_reads(function);
    // These show that `__members__` is no dict.
    let shows = matches!(function, Expr::Attr(..))
        || matches!(function, Expr::Name(name) if matches!(&*name.id, "print" | "repr" | "str"));
    let members = |value: &Expr| matches!(value, Expr::Attr(_, name) if &*name.id == "__members__");
    let arg = |arg| match arg {
        Arg::Pos(value) if shows && members(&value) => Arg::Pos(value),
        Arg::Pos(value) if reads => Arg::Pos(snapshot(value)),
        Arg::StarStar(value) => Arg::StarStar(snapshot(value)),
        other => other,
    };
    args.into_iter().map(arg).collect()
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Self {
        let line = tokens.last().map_or(1, |t| t.line);
        Self {
            tokens,
            pos: 0,
            end: Token { tok: Tok::Eof, line, keyword: false },
            locations: None,
            in_function: false,
            yields: false,
            notices: false,
            package: String::new(),
        }
    }

    fn site(&mut self, start: usize, op: usize) {
        if let Some(locations) = &mut self.locations
            && let Some(first) = locations.tokens.get(start)
            && let Some(operator) = locations.tokens.get(op)
            && let Some(last) = locations.tokens.get(self.pos.saturating_sub(1))
        {
            locations.sites.push(Site { expression: first.start..last.end, operator: operator.clone() });
        }
    }

    fn token_at(&self, offset: usize) -> &Token {
        self.tokens.get(self.pos.saturating_add(offset)).unwrap_or(&self.end)
    }

    fn tok(&self) -> &Tok {
        &self.token_at(0).tok
    }

    fn line(&self) -> u32 {
        self.token_at(0).line
    }

    /// The current line, and whether the logical line it is in ends on a later one.
    fn logical_line(&self) -> (u32, bool) {
        let line = self.line();
        let rest = self.tokens.get(self.pos..).unwrap_or_default();
        let end = rest.iter().find(|token| matches!(token.tok, Tok::Newline)).unwrap_or(&self.end);
        (line, end.line != line)
    }

    /// Whether the coming expression starts on the line of the token before it, even if it is in
    /// parentheses, whose contents may start on a later one.
    fn starts_here(&self) -> bool {
        let line = self.pos.checked_sub(1).and_then(|last| self.tokens.get(last)).map(|token| token.line);
        let mut rest = self.tokens.get(self.pos..).unwrap_or_default().iter();
        rest.find(|token| token.tok != Tok::Op("(")).map(|token| token.line) == line
    }

    const fn advance(&mut self, n: usize) {
        self.pos = self.pos.saturating_add(n);
    }

    fn err<T>(&self, message: impl Into<String>) -> ParseResult<T> {
        Err((self.line(), message.into()))
    }

    /// Whether the next token is of the kind of `tok`, which has no value.
    fn at(&self, tok: &Tok) -> bool {
        std::mem::discriminant(self.tok()) == std::mem::discriminant(tok)
    }

    const fn consume_if(&mut self, matched: bool) -> bool {
        if matched {
            self.advance(1);
        }
        matched
    }

    fn eat(&mut self, tok: &Tok) -> bool {
        self.consume_if(self.at(tok))
    }

    fn at_op(&self, op: &str) -> bool {
        matches!(self.tok(), Tok::Op(o) if same(o, op))
    }

    fn eat_op(&mut self, op: &str) -> bool {
        self.consume_if(self.at_op(op))
    }

    fn expect_op(&mut self, op: &str) -> ParseResult<()> {
        if self.eat_op(op) { Ok(()) } else { self.err(format!("expected '{op}'")) }
    }

    fn at_kw(&self, kw: &str) -> bool {
        let token = self.token_at(0);
        token.keyword && matches!(&token.tok, Tok::Name(n) if same(n, kw))
    }

    fn eat_kw(&mut self, kw: &str) -> bool {
        self.consume_if(self.at_kw(kw))
    }

    fn expect_kw(&mut self, kw: &str) -> ParseResult<()> {
        if self.eat_kw(kw) { Ok(()) } else { self.err(format!("expected '{kw}'")) }
    }

    fn ident(&mut self) -> ParseResult<Text> {
        match self.tok() {
            Tok::Name(n) if !self.token_at(0).keyword => {
                let n = n.clone();
                self.advance(1);
                Ok(n)
            }
            _ => self.err("expected a name"),
        }
    }

    /// A name followed by `op`, as in `x := ...` or `key=value`.
    fn name_before(&self, op: &str) -> Option<Text> {
        match (self.tok(), &self.token_at(1).tok) {
            (Tok::Name(n), Tok::Op(o)) if same(o, op) && !self.token_at(0).keyword => Some(n.clone()),
            _ => None,
        }
    }

    fn opt<T>(&mut self, present: bool, parse: impl FnOnce(&mut Self) -> ParseResult<T>) -> ParseResult<Option<T>> {
        if present { parse(self).map(Some) } else { Ok(None) }
    }

    /// Items separated by commas until `close` (consumed), allowing a trailing comma.
    fn items_until<T>(
        &mut self,
        close: &str,
        mut item: impl FnMut(&mut Self) -> ParseResult<T>,
    ) -> ParseResult<Vec<T>> {
        let mut items = Vec::new();
        while !self.eat_op(close) {
            items.push(item(self)?);
            if !self.eat_op(",") {
                self.expect_op(close)?;
                break;
            }
        }
        Ok(items)
    }

    fn check(&self, expr: &Expr, starred: bool) -> ParseResult<()> {
        check_target(expr, starred).map_err(|m| (self.line(), m))
    }

    // ---------------------------------------------------------------- statements

    fn statement(&mut self, out: &mut Vec<Stmt>) -> ParseResult<()> {
        let outside = std::mem::take(&mut self.yields);
        let before = out.len();
        let result = self.any_statement(out);
        // Those on one line know it themselves.
        if self.yields
            && !out.iter().skip(before).any(|stmt| stmt.yields)
            && let Some(stmt) = out.last_mut()
        {
            stmt.yields = true;
        }
        self.yields |= outside;
        result
    }

    /// Reads the body of a function or class. Reports whether it yields, and what that is in.
    fn body(&mut self, function: bool) -> ParseResult<(Vec<Stmt>, bool, bool)> {
        let outside = (self.in_function, self.yields, self.notices);
        (self.in_function, self.yields, self.notices) = (function, false, false);
        let body = self.block()?;
        let (yields, notices) = (self.yields, self.notices);
        (self.in_function, self.yields, self.notices) = outside;
        Ok((body, yields, notices))
    }

    fn any_statement(&mut self, out: &mut Vec<Stmt>) -> ParseResult<()> {
        let (line, spans) = self.logical_line();
        let Tok::Name(word) = self.tok().clone() else {
            if self.at_op("@") {
                return self.decorated(out);
            }
            return self.simple_statements(out);
        };
        let kind = match &*word {
            "if" => {
                self.advance(1);
                self.if_rest()?
            }
            "while" => {
                self.advance(1);
                let cond = self.named_test()?;
                StmtKind::While(cond, self.block()?, self.else_block()?)
            }
            "for" => {
                self.advance(1);
                let target = self.target_list()?;
                self.expect_kw("in")?;
                let iter = self.star_expressions()?;
                StmtKind::For(target, iter, self.block()?, self.else_block()?)
            }
            "try" => {
                self.advance(1);
                self.try_rest()?
            }
            "with" => self.with_stmt()?,
            "def" => self.def_stmt(Vec::new())?,
            "class" => self.class_stmt(Vec::new())?,
            "async" => return self.err("'async' statements are unsupported"),
            "match" if let Some(kind) = self.match_stmt()? => kind,
            _ => return self.simple_statements(out),
        };
        out.push(Stmt::new(line, spans, kind));
        Ok(())
    }

    fn decorated(&mut self, out: &mut Vec<Stmt>) -> ParseResult<()> {
        let mut decorators = Vec::new();
        while self.eat_op("@") {
            decorators.push(self.named_test()?);
            if !self.eat(&Tok::Newline) {
                return self.err("expected a newline after a decorator");
            }
        }
        let line = self.line();
        let kind = if self.at_kw("def") {
            self.def_stmt(decorators)?
        } else if self.at_kw("class") {
            self.class_stmt(decorators)?
        } else {
            return self.err("decorators must precede def or class");
        };
        out.push(Stmt::new(line, true, kind));
        Ok(())
    }

    fn with_stmt(&mut self) -> ParseResult<StmtKind> {
        self.advance(1);
        // `with (a as x, b as y):` lists items in parentheses. Like CPython's grammar, that reading
        // wins only if the closing parenthesis is followed by the colon; otherwise the parentheses
        // belong to the first item's expression, as in `with (yield_lock()) as lock:`.
        if self.at_op("(") {
            let start = self.pos;
            self.advance(1);
            if let Ok(items) = self.with_items(true)
                && self.eat_op(")")
                && self.at_op(":")
            {
                return self.with_body(items);
            }
            self.pos = start;
        }
        let items = self.with_items(false)?;
        self.with_body(items)
    }

    fn with_body(&mut self, items: Vec<(Expr, Option<Expr>)>) -> ParseResult<StmtKind> {
        let body = self.block()?;
        // Others than files may notice that a generator is given up.
        let opens = |(context, _): &(Expr, Option<Expr>)| match context {
            Expr::Call(function, ..) => match &**function {
                Expr::Name(name) => &*name.id == "open",
                Expr::Attr(_, name) => &*name.id == "open",
                _ => false,
            },
            _ => false,
        };
        self.notices |= self.yields && !items.iter().all(opens);
        Ok(StmtKind::With(items, body))
    }

    fn with_items(&mut self, parenthesized: bool) -> ParseResult<Vec<(Expr, Option<Expr>)>> {
        let mut items = Vec::new();
        loop {
            let context = self.test()?;
            let target = self.opt(self.at_kw("as"), |p| {
                p.advance(1);
                p.target()
            })?;
            items.push((context, target));
            if !self.eat_op(",") || (parenthesized && self.at_op(")")) {
                break;
            }
        }
        Ok(items)
    }

    fn def_stmt(&mut self, decorators: Vec<Expr>) -> ParseResult<StmtKind> {
        self.advance(1);
        let name = self.ident()?;
        self.expect_op("(")?;
        let mut def = self.params(")", name.clone(), false)?;
        self.expect_op(")")?;
        if self.eat_op("->") {
            self.test()?;
        }
        if let Tok::Later(later) = &self.token_at(1).tok {
            def.body = Body::from(later.clone());
            self.expect_op(":")?;
            self.advance(1);
            return Ok(StmtKind::Def(Name::new(name), Rc::new(def), decorators));
        }
        let body;
        (body, def.generator, def.notices) = self.body(true)?;
        def.set_body(body);
        if def.generator {
            // The native tier leaves it alone, as if compiling it had failed.
            def.native_calls.set(u32::MAX);
        }
        Ok(StmtKind::Def(Name::new(name), Rc::new(def), decorators))
    }

    fn class_stmt(&mut self, decorators: Vec<Expr>) -> ParseResult<StmtKind> {
        self.advance(1);
        let name = self.ident()?;
        let mut bases = Vec::new();
        let mut keywords = Vec::new();
        if self.eat_op("(") {
            for arg in self.call_args()? {
                match arg {
                    Arg::Pos(e) => bases.push(e),
                    Arg::Kw(k, e) => keywords.push((k, e)),
                    _ => return self.err("starred class bases are unsupported"),
                }
            }
        }
        let (body, ..) = self.body(false)?;
        let fields = body
            .iter()
            .filter_map(|stmt| match &stmt.kind {
                StmtKind::AnnAssign(Expr::Name(n), _, classvar) => Some((n.id.clone(), *classvar)),
                _ => None,
            })
            .collect();
        let def = ClassDef {
            name: name.clone(),
            bases,
            keywords,
            body,
            scope: ScopeInfo::default(),
            decorators,
            slot_names: RefCell::new(Vec::new()),
            fields,
            nested: Cell::new(false),
        };
        Ok(StmtKind::Class(Name::new(name), Rc::new(def)))
    }

    fn if_rest(&mut self) -> ParseResult<StmtKind> {
        let cond = self.named_test()?;
        let body = self.block()?;
        let orelse = if self.at_kw("elif") {
            let (line, spans) = self.logical_line();
            self.advance(1);
            let outside = std::mem::take(&mut self.yields);
            let rest = Stmt::new(line, spans, self.if_rest()?);
            let yields = self.yields;
            self.yields |= outside;
            vec![Stmt { yields, ..rest }]
        } else {
            self.else_block()?
        };
        Ok(StmtKind::If(cond, body, orelse))
    }

    fn else_block(&mut self) -> ParseResult<Vec<Stmt>> {
        if self.eat_kw("else") { self.block() } else { Ok(Vec::new()) }
    }

    fn try_rest(&mut self) -> ParseResult<StmtKind> {
        let body = self.block()?;
        let mut handlers = Vec::new();
        while self.eat_kw("except") {
            if handlers.last().is_some_and(|last: &ExceptClause| last.kind.is_none()) {
                return self.err("default 'except:' must be last");
            }
            if self.at_op("*") {
                return self.err("except* is unsupported");
            }
            let mut kind = None;
            let mut name = None;
            if !self.at_op(":") {
                let first = self.test()?;
                if self.at_op(",") {
                    let mut items = vec![first];
                    while self.eat_op(",") {
                        items.push(self.test()?);
                    }
                    kind = Some(Expr::Tuple(items));
                } else {
                    kind = Some(first);
                    if self.eat_kw("as") {
                        name = Some(Name::new(self.ident()?));
                    }
                }
            }
            handlers.push(ExceptClause { kind, name, body: self.block()? });
        }
        let orelse = if handlers.is_empty() { Vec::new() } else { self.else_block()? };
        let finally = if self.eat_kw("finally") { self.block()? } else { Vec::new() };
        if handlers.is_empty() && finally.is_empty() {
            return self.err("expected 'except' or 'finally' block");
        }
        self.notices |= self.yields && (!finally.is_empty() || handlers.iter().any(notices_exit));
        Ok(StmtKind::Try { body, handlers, orelse, finally })
    }

    fn block(&mut self) -> ParseResult<Vec<Stmt>> {
        self.expect_op(":")?;
        let mut body = Vec::new();
        if !self.eat(&Tok::Newline) {
            self.simple_statements(&mut body)?;
            return Ok(body);
        }
        self.indented()
    }

    /// The statements after the line that a block belongs to.
    fn indented(&mut self) -> ParseResult<Vec<Stmt>> {
        let mut body = Vec::new();
        if !self.eat(&Tok::Indent) {
            return self.err("expected an indented block");
        }
        while !self.eat(&Tok::Dedent) {
            if self.at(&Tok::Eof) {
                return self.err("unexpected end of file");
            }
            self.statement(&mut body)?;
        }
        Ok(body)
    }

    fn simple_statements(&mut self, out: &mut Vec<Stmt>) -> ParseResult<()> {
        loop {
            let (line, spans) = self.logical_line();
            let kind = self.small_statement()?;
            let yields = matches!(kind, StmtKind::Yield { .. });
            self.yields |= yields;
            out.push(Stmt { yields, ..Stmt::new(line, spans, kind) });
            if !self.eat_op(";") || self.at(&Tok::Newline) {
                break;
            }
        }
        if self.eat(&Tok::Newline) { Ok(()) } else { self.err("invalid syntax") }
    }

    fn small_statement(&mut self) -> ParseResult<StmtKind> {
        let start = self.pos;
        if let Tok::Name(word) = self.tok().clone()
            && let Some(kind) = self.keyword_statement(&word)?
        {
            return Ok(kind);
        }
        if let Some(kind) = self.whole_yield(&mut Vec::new())? {
            return Ok(kind);
        }
        if let Some(kind) = self.soft_keyword_statement()? {
            return Ok(kind);
        }
        let first = self.star_expressions()?;
        let op = match self.tok() {
            Tok::Op(op) => *op,
            _ => "",
        };
        if let Some((_, aug)) = AUG_OPS.iter().find(|(text, _)| *text == op) {
            let operator = self.pos;
            self.advance(1);
            self.check(&first, false)?;
            if matches!(first, Expr::Tuple(_) | Expr::List(_)) {
                return self.err("illegal expression for augmented assignment");
            }
            let right = self.star_expressions()?;
            self.site(start, operator);
            return Ok(StmtKind::AugAssign(first, *aug, right));
        }
        match op {
            ":" => {
                self.advance(1);
                self.check(&first, false)?;
                if matches!(first, Expr::Tuple(_) | Expr::List(_)) {
                    return self.err("only single target can be annotated");
                }
                let classvar = special_annotation(&self.test()?);
                let value = self.opt(self.at_op("="), |p| {
                    p.advance(1);
                    p.star_expressions()
                })?;
                Ok(StmtKind::AnnAssign(first, value, classvar))
            }
            "=" => {
                let (mut targets, mut value) = (Vec::new(), first);
                while self.at_op("=") {
                    self.check(&value, true)?;
                    targets.push(value);
                    self.advance(1);
                    if let Some(kind) = self.whole_yield(&mut targets)? {
                        return Ok(kind);
                    }
                    value = self.star_expressions()?;
                }
                Ok(StmtKind::Assign(targets, value))
            }
            _ if matches!(first, Expr::Starred(_)) => self.err("can't use starred expression here"),
            _ => Ok(StmtKind::Expr(first)),
        }
    }

    /// A `yield`, in parentheses or not, that ends the statement.
    fn whole_yield(&mut self, targets: &mut Vec<Expr>) -> ParseResult<Option<StmtKind>> {
        if self.at_kw("yield") {
            return self.yielded(std::mem::take(targets)).map(Some);
        }
        let start = self.pos;
        if self.eat_op("(") && self.at_kw("yield") {
            let kind = self.yielded(Vec::new())?;
            if self.eat_op(")")
                && self.at_simple_end()
                && let StmtKind::Yield { value, from, .. } = kind
            {
                return Ok(Some(StmtKind::Yield { targets: std::mem::take(targets), value, from }));
            }
        }
        self.pos = start;
        Ok(None)
    }

    fn yielded(&mut self, targets: Vec<Expr>) -> ParseResult<StmtKind> {
        if !self.in_function {
            return self.err("'yield' outside function");
        }
        self.advance(1);
        let from = self.eat_kw("from");
        let value = if from { Some(self.test()?) } else { self.opt(!self.at_simple_end(), Self::star_expressions)? };
        Ok(StmtKind::Yield { targets, value, from })
    }

    fn keyword_statement(&mut self, word: &str) -> ParseResult<Option<StmtKind>> {
        let simple = match word {
            "pass" => Some(StmtKind::Pass),
            "break" => Some(StmtKind::Break),
            "continue" => Some(StmtKind::Continue),
            _ => None,
        };
        if simple.is_some() {
            self.advance(1);
            return Ok(simple);
        }
        if !matches!(word, "return" | "raise" | "global" | "nonlocal" | "del" | "assert" | "import" | "from") {
            return Ok(None);
        }
        self.advance(1);
        let kind = match word {
            "return" => StmtKind::Return(self.opt(!self.at_simple_end(), Self::star_expressions)?),
            "raise" if self.at_simple_end() => StmtKind::Raise(None, None),
            "raise" => {
                let exc = self.test()?;
                StmtKind::Raise(
                    Some(exc),
                    self.opt(self.at_kw("from"), |p| {
                        p.advance(1);
                        p.test()
                    })?,
                )
            }
            "global" | "nonlocal" => {
                let mut names = vec![self.ident()?];
                while self.eat_op(",") {
                    names.push(self.ident()?);
                }
                if word == "global" { StmtKind::Global(names) } else { StmtKind::Nonlocal(names) }
            }
            "del" => {
                let mut targets = vec![self.target()?];
                while self.eat_op(",") && !self.at_simple_end() {
                    targets.push(self.target()?);
                }
                StmtKind::Del(targets)
            }
            "assert" => {
                let starts_here = self.starts_here();
                let start = self.pos;
                let test = self.test()?;
                if let Some(locations) = &mut self.locations
                    && let Some(first) = locations.tokens.get(start)
                    && let Some(last) = locations.tokens.get(self.pos.saturating_sub(1))
                {
                    locations.test = Some(first.start..last.end);
                }
                if matches!(&test, Expr::Tuple(items) if !items.is_empty()) {
                    return self.err("assertion on a tuple emits a SyntaxWarning");
                }
                StmtKind::Assert(
                    test,
                    self.opt(self.at_op(","), |p| {
                        p.advance(1);
                        p.test()
                    })?,
                    starts_here,
                )
            }
            "import" => self.import()?,
            _ => self.import_from()?,
        };
        Ok(Some(kind))
    }

    /// `lazy import`, `lazy from` and `type`, whose first words are also names.
    fn soft_keyword_statement(&mut self) -> ParseResult<Option<StmtKind>> {
        let Tok::Name(word) = self.tok() else { return Ok(None) };
        let Tok::Name(next) = &self.token_at(1).tok else { return Ok(None) };
        match (&**word, &**next) {
            ("lazy", "import") => {
                self.advance(2);
                let StmtKind::Import(names, _) = self.import()? else { return self.err("expected names") };
                if names.iter().any(|(name, ..)| name.contains('.') && super::modules::module_static(name).is_none()) {
                    return self.err("lazy imports of submodules are unsupported");
                }
                Ok(Some(StmtKind::Import(names, true)))
            }
            ("lazy", "from") => {
                self.advance(2);
                match self.import_from()? {
                    StmtKind::ImportFrom(module, names) if super::modules::module_static(&module).is_some() => {
                        Ok(Some(StmtKind::ImportFrom(module, names)))
                    }
                    _ => self.err("lazy imports of names are unsupported"),
                }
            }
            ("type", _) if !self.token_at(1).keyword && matches!(self.token_at(2).tok, Tok::Op("=")) => {
                // Nothing binds the name, so a program that reads it cannot run natively.
                self.advance(3);
                self.test()?;
                Ok(Some(StmtKind::Pass))
            }
            _ => Ok(None),
        }
    }

    fn import(&mut self) -> ParseResult<StmtKind> {
        let mut names = Vec::new();
        loop {
            let module = self.dotted()?;
            if self.eat_kw("as") {
                names.push((module, Name::new(self.ident()?), true));
            } else {
                let top: Text = Text::from(module.split('.').next().unwrap_or_default());
                names.push((module, Name::new(top), false));
            }
            if !self.eat_op(",") {
                return Ok(StmtKind::Import(names, false));
            }
        }
    }

    fn import_from(&mut self) -> ParseResult<StmtKind> {
        let mut level = 0usize;
        while let Some(dots) = [(".", 1), ("...", 3)].iter().find_map(|(op, dots)| self.eat_op(op).then_some(*dots)) {
            level = level.saturating_add(dots);
        }
        let module = if level == 0 { self.dotted()? } else { self.relative(level)? };
        self.expect_kw("import")?;
        if self.at_op("*") {
            return self.err("star imports are unsupported");
        }
        let paren = self.eat_op("(");
        let mut names = Vec::new();
        while !(paren && self.at_op(")")) {
            let name = self.ident()?;
            let bound = if self.eat_kw("as") { self.ident()? } else { name.clone() };
            names.push((name, Name::new(bound)));
            if !self.eat_op(",") {
                break;
            }
        }
        if paren {
            self.expect_op(")")?;
        }
        Ok(StmtKind::ImportFrom(module, names))
    }

    /// The full name of the module that this many dots and the name behind them stand for.
    fn relative(&mut self, level: usize) -> ParseResult<Text> {
        let mut package = std::mem::take(&mut self.package);
        let full = package.len();
        let end = (1..level).try_fold(full, |end, _| package.get(..end)?.rfind('.'));
        let Some(end) = end.filter(|end| *end > 0) else { return self.err("a relative import from outside a package") };
        let base = package.get(..end).unwrap_or_default().to_string();
        std::mem::swap(&mut self.package, &mut package);
        Ok(Text::from(if self.at_kw("import") { base } else { format!("{base}.{}", self.dotted()?) }))
    }

    fn at_simple_end(&self) -> bool {
        matches!(self.tok(), Tok::Newline | Tok::Eof | Tok::Op(";"))
    }

    fn dotted(&mut self) -> ParseResult<Text> {
        let mut name = self.ident()?.to_string();
        while self.eat_op(".") {
            name.push('.');
            name.push_str(&self.ident()?);
        }
        Ok(Text::from(name))
    }

    fn annotation(&mut self, lambda: bool) -> ParseResult<()> {
        if !lambda && self.eat_op(":") {
            self.test()?;
        }
        Ok(())
    }

    /// Parameters for `def` (closed by ')') or `lambda` (closed by ':').
    fn params(&mut self, close: &str, name: Text, lambda: bool) -> ParseResult<FuncDef> {
        let mut def = FuncDef {
            label: super::attrs::label(&name),
            name,
            params: Vec::new(),
            vararg: None,
            positional: 0,
            unnamed: 0,
            kwarg: None,
            body: Body::default(),
            generator: false,
            notices: false,
            returns_item: false,
            scope: ScopeInfo::default(),
            native_calls: std::cell::Cell::new(0),
        };
        let (mut keyword_only, mut seen_default) = (false, false);
        while !self.at_op(close) {
            if self.eat_op("**") {
                def.kwarg = Some(Name::new(self.param_name(&def)?));
                self.annotation(lambda)?;
                self.eat_op(",");
                break;
            }
            if self.eat_op("*") {
                if keyword_only {
                    return self.err("duplicate '*' in parameters");
                }
                keyword_only = true;
                if !self.at_op(",") {
                    def.vararg = Some(Name::new(self.param_name(&def)?));
                    self.annotation(lambda)?;
                } else if matches!(self.token_at(1).tok, Tok::Op(_)) {
                    return self.err("named parameters must follow bare *");
                }
            } else if self.eat_op("/") {
                if keyword_only || def.unnamed > 0 || def.params.is_empty() {
                    return self.err("'/' must come once, between the positional parameters");
                }
                def.unnamed = def.positional;
            } else {
                let param = self.param_name(&def)?;
                self.annotation(lambda)?;
                let default = self.opt(self.at_op("="), |p| {
                    p.advance(1);
                    p.test()
                })?;
                if default.is_some() {
                    seen_default = true;
                } else if seen_default && !keyword_only {
                    return self.err("parameter without a default follows parameter with a default");
                }
                def.params.push(Param { name: Name::new(param), default });
                if !keyword_only {
                    def.positional = def.positional.saturating_add(1);
                }
            }
            if !self.eat_op(",") {
                break;
            }
        }
        Ok(def)
    }

    /// The name of a parameter that the function does not have yet.
    fn param_name(&mut self, def: &FuncDef) -> ParseResult<Text> {
        let name = self.ident()?;
        let mut names = def.params.iter().map(|param| &param.name).chain(&def.vararg);
        if names.any(|taken| taken.id == name) {
            return self.err("duplicate parameter in function definition");
        }
        Ok(name)
    }

    // ---------------------------------------------------------------- expressions

    /// A comma-separated list that may contain starred items; a trailing comma makes a tuple.
    fn star_expressions(&mut self) -> ParseResult<Expr> {
        let item = |parser: &mut Self| {
            let bare = parser.name_before(":=").is_some();
            if bare {
                parser.err("an assignment expression needs parentheses here")
            } else {
                parser.star_expr_or_test()
            }
        };
        self.comma_tuple(item, Self::expr_end)
    }

    fn comma_tuple(
        &mut self,
        item: fn(&mut Self) -> ParseResult<Expr>,
        at_end: impl Fn(&Self) -> bool,
    ) -> ParseResult<Expr> {
        let first = item(self)?;
        if !self.at_op(",") {
            return Ok(first);
        }
        let mut items = vec![first];
        while self.eat_op(",") && !at_end(self) {
            items.push(item(self)?);
        }
        Ok(Expr::Tuple(items))
    }

    fn expr_end(&self) -> bool {
        match self.tok() {
            Tok::Newline | Tok::Eof => true,
            Tok::Op(op) => {
                matches!(*op, ")" | "]" | "}" | "=" | ":" | ";" | "@=") || AUG_OPS.iter().any(|(o, _)| o == op)
            }
            Tok::Name(n) => &**n == "in",
            _ => false,
        }
    }

    fn star_expr_or_test(&mut self) -> ParseResult<Expr> {
        if self.eat_op("*") { Ok(Expr::Starred(boxed(self.binary(0)?))) } else { self.named_test() }
    }

    /// Assignment and loop target lists, parsed at bitwise-or precedence.
    fn target_list(&mut self) -> ParseResult<Expr> {
        let expr = self.comma_tuple(Self::target_item, |parser| parser.at_kw("in") || parser.at_op("="))?;
        self.check(&expr, true)?;
        Ok(expr)
    }

    fn target_item(&mut self) -> ParseResult<Expr> {
        if self.eat_op("*") { Ok(Expr::Starred(boxed(self.binary(0)?))) } else { self.binary(0) }
    }

    fn target(&mut self) -> ParseResult<Expr> {
        let expr = self.binary(0)?;
        self.check(&expr, true)?;
        Ok(expr)
    }

    fn named_test(&mut self) -> ParseResult<Expr> {
        if let Some(name) = self.name_before(":=") {
            self.advance(2);
            return Ok(Expr::Walrus(Name::new(name), boxed(self.test()?)));
        }
        self.test()
    }

    fn test(&mut self) -> ParseResult<Expr> {
        if self.eat_kw("lambda") {
            let mut def = self.params(":", Text::from("<lambda>"), true)?;
            self.expect_op(":")?;
            let (line, spans) = self.logical_line();
            def.set_body(vec![Stmt::new(line, spans, StmtKind::Return(Some(self.test()?)))]);
            return Ok(Expr::Lambda(Rc::new(def)));
        }
        let expr = self.or_test()?;
        if !self.eat_kw("if") {
            return Ok(expr);
        }
        let cond = self.or_test()?;
        self.expect_kw("else")?;
        Ok(Expr::IfExp(boxed(cond), boxed(expr), boxed(self.test()?)))
    }

    fn or_test(&mut self) -> ParseResult<Expr> {
        let mut left = self.and_test()?;
        while self.eat_kw("or") {
            left = Expr::Or(boxed(left), boxed(self.and_test()?));
        }
        Ok(left)
    }

    fn and_test(&mut self) -> ParseResult<Expr> {
        let mut left = self.not_test()?;
        while self.eat_kw("and") {
            left = Expr::And(boxed(left), boxed(self.not_test()?));
        }
        Ok(left)
    }

    fn not_test(&mut self) -> ParseResult<Expr> {
        if self.eat_kw("not") { Ok(Expr::Unary(UnaryOp::Not, boxed(self.not_test()?))) } else { self.comparison() }
    }

    fn comparison_op(&mut self) -> Option<CmpOp> {
        let next_is = |p: &Self, word: &str| matches!(&p.token_at(1).tok, Tok::Name(m) if &**m == word);
        let (op, width) = match self.tok() {
            Tok::Op("==") => (CmpOp::Eq, 1),
            Tok::Op("!=") => (CmpOp::Ne, 1),
            Tok::Op("<") => (CmpOp::Lt, 1),
            Tok::Op("<=") => (CmpOp::Le, 1),
            Tok::Op(">") => (CmpOp::Gt, 1),
            Tok::Op(">=") => (CmpOp::Ge, 1),
            Tok::Name(n) if &**n == "in" => (CmpOp::In, 1),
            Tok::Name(n) if &**n == "is" && next_is(self, "not") => (CmpOp::IsNot, 2),
            Tok::Name(n) if &**n == "is" => (CmpOp::Is, 1),
            Tok::Name(n) if &**n == "not" && next_is(self, "in") => (CmpOp::NotIn, 2),
            _ => return None,
        };
        self.advance(width);
        Some(op)
    }

    fn comparison(&mut self) -> ParseResult<Expr> {
        let mut left = self.binary(0)?;
        let mut ops = Vec::new();
        while let Some(op) = self.comparison_op() {
            let right = self.binary(0)?;
            let right = match op {
                CmpOp::In | CmpOp::NotIn => search_path(snapshot(right)),
                CmpOp::Eq | CmpOp::Ne => snapshot(right),
                _ => right,
            };
            if ops.is_empty() && matches!(op, CmpOp::Eq | CmpOp::Ne) {
                left = snapshot(left);
            }
            ops.push((op, right));
        }
        if ops.is_empty() {
            return Ok(left);
        }
        // CPython emits a SyntaxWarning for identity tests against literals.
        let literal = |e: &Expr| {
            matches!(
                e,
                Expr::Const(Value::Str(_) | Value::Int(_) | Value::Float(_) | Value::Bytes(_))
                    | Expr::Tuple(_)
                    | Expr::List(_)
                    | Expr::Dict(_)
                    | Expr::Set(_)
                    | Expr::FStr(_)
            )
        };
        let mut previous = &left;
        for (op, right) in &ops {
            if matches!(op, CmpOp::Is | CmpOp::IsNot) && (literal(previous) || literal(right)) {
                return self.err("identity comparison with a literal emits a SyntaxWarning");
            }
            previous = right;
        }
        Ok(Expr::Compare(boxed(left), ops))
    }

    /// An expression of binary operators that bind at least as tightly as `least`.
    fn binary(&mut self, least: u8) -> ParseResult<Expr> {
        let start = self.pos;
        let mut left = self.factor()?;
        while let Tok::Op(text) = self.tok()
            && let Some((level, op)) = binary_operator(text)
            && level >= least
        {
            let operator = self.pos;
            self.advance(1);
            left = Expr::Bin(op, boxed(left), boxed(self.binary(level.saturating_add(1))?));
            self.site(start, operator);
        }
        Ok(left)
    }

    fn factor(&mut self) -> ParseResult<Expr> {
        let op = match self.tok() {
            Tok::Op("-") => UnaryOp::Neg,
            Tok::Op("+") => UnaryOp::Pos,
            Tok::Op("~") => UnaryOp::Invert,
            _ => return self.power(),
        };
        self.advance(1);
        let operand = self.factor()?;
        // Fold negative literals so the most negative integer stays a constant.
        Ok(match (op, operand) {
            (UnaryOp::Neg, Expr::Const(Value::Int(v))) if v != i64::MIN => Expr::Const(Value::Int(v.saturating_neg())),
            (UnaryOp::Neg, Expr::Const(Value::Float(v))) => Expr::Const(Value::Float(-v)),
            (op, operand) => Expr::Unary(op, boxed(operand)),
        })
    }

    fn power(&mut self) -> ParseResult<Expr> {
        if self.at_kw("await") {
            return self.err("await is unsupported");
        }
        let base = self.primary()?;
        if self.eat_op("**") { Ok(Expr::Bin(BinOp::Pow, boxed(base), boxed(self.factor()?))) } else { Ok(base) }
    }

    fn primary(&mut self) -> ParseResult<Expr> {
        let position = self.pos;
        let start = self.line();
        let mut expr = self.atom()?;
        let mut named = start;
        loop {
            let operator = self.pos;
            if self.eat_op(".") {
                named = self.line();
                let name = self.ident()?;
                let object = match &*name {
                    "insert" | "append" => search_path(expr),
                    "items" | "keys" | "values" | "get" | "copy" => snapshot(expr),
                    _ => expr,
                };
                expr = Expr::Attr(boxed(object), Box::new(AttrName::new(name)));
            } else if self.eat_op("(") {
                if matches!(
                    expr,
                    Expr::Const(_)
                        | Expr::Tuple(_)
                        | Expr::List(_)
                        | Expr::Dict(_)
                        | Expr::Set(_)
                        | Expr::FStr(_)
                        | Expr::Comp(_)
                ) {
                    return self.err("calling a literal emits a SyntaxWarning");
                }
                // The name of a method on a later line counts, but not for every kind of call.
                let line = if matches!(expr, Expr::Attr(..)) && named != start { 0 } else { start };
                let args = snapshots(&expr, self.call_args()?);
                expr = Expr::Call(boxed(expr), args, line);
                self.site(position, operator);
            } else if self.eat_op("[") {
                let index = self.subscript_list()?;
                self.expect_op("]")?;
                if never_indexed(&expr, &index) {
                    return self.err("such a subscript emits a SyntaxWarning");
                }
                expr = Expr::Sub(boxed(snapshot(expr)), boxed(index));
                self.site(position, operator);
            } else {
                return Ok(expr);
            }
        }
    }

    fn call_args(&mut self) -> ParseResult<Vec<Arg>> {
        self.items_until(")", Self::argument)
    }

    fn argument(&mut self) -> ParseResult<Arg> {
        if self.eat_op("**") {
            return Ok(Arg::StarStar(self.test()?));
        }
        if self.eat_op("*") {
            return Ok(Arg::Star(self.test()?));
        }
        if let Some(name) = self.name_before("=") {
            self.advance(2);
            return Ok(Arg::Kw(name, self.test()?));
        }
        let start = self.line();
        let value = self.named_test()?;
        let value = if self.at_kw("for") { self.comprehension(CompKind::Gen, value, None, start)? } else { value };
        Ok(Arg::Pos(value))
    }

    fn subscript_list(&mut self) -> ParseResult<Expr> {
        self.comma_tuple(Self::subscript, |parser| parser.at_op("]"))
    }

    fn slice_part(&mut self, ends: &[&str]) -> ParseResult<Option<Box<Expr>>> {
        if ends.iter().any(|e| self.at_op(e)) { Ok(None) } else { Ok(Some(boxed(self.test()?))) }
    }

    fn subscript(&mut self) -> ParseResult<Expr> {
        let lower = if self.at_op(":") {
            None
        } else {
            let value = self.named_test()?;
            if !self.at_op(":") {
                return Ok(value);
            }
            Some(boxed(value))
        };
        self.expect_op(":")?;
        let upper = self.slice_part(&[":", "]", ","])?;
        let step = if self.eat_op(":") { self.slice_part(&["]", ","])? } else { None };
        Ok(Expr::Slice(lower, upper, step))
    }

    fn atom(&mut self) -> ParseResult<Expr> {
        if let Tok::Str(_) = self.tok() {
            return self.strings();
        }
        let expr = match self.tok().clone() {
            Tok::Int(v) => Expr::Const(Value::Int(v)),
            Tok::BigInt(v) => Expr::Const(Value::BigInt(v)),
            Tok::Float(v) => Expr::Const(Value::Float(v)),
            Tok::Name(n) => match &*n {
                "None" => Expr::Const(Value::None),
                "True" => Expr::Const(Value::Bool(true)),
                "False" => Expr::Const(Value::Bool(false)),
                _ if is_keyword(&n) => return self.err(format!("unexpected keyword '{n}'")),
                _ => Expr::Name(Name::new(n)),
            },
            Tok::Op("...") => Expr::Const(Value::Ellipsis),
            Tok::Op("(") => {
                self.advance(1);
                return self.paren();
            }
            Tok::Op("[") => {
                self.advance(1);
                return self.list();
            }
            Tok::Op("{") => {
                self.advance(1);
                return self.brace();
            }
            _ => return self.err("invalid syntax"),
        };
        self.advance(1);
        Ok(expr)
    }

    fn paren(&mut self) -> ParseResult<Expr> {
        if self.eat_op(")") {
            return Ok(Expr::Tuple(Vec::new()));
        }
        if self.at_kw("yield") {
            return self.err("yield is unsupported");
        }
        let start = self.line();
        let first = self.star_expr_or_test()?;
        if self.at_kw("for") {
            return self.closed_comprehension(CompKind::Gen, first, None, ")", start);
        }
        if self.eat_op(")") {
            return if matches!(first, Expr::Starred(_)) {
                self.err("cannot use starred expression here")
            } else {
                Ok(first)
            };
        }
        self.expect_op(",")?;
        let mut items = vec![first];
        items.extend(self.items_until(")", Self::star_expr_or_test)?);
        Ok(Expr::Tuple(items))
    }

    fn list(&mut self) -> ParseResult<Expr> {
        if self.eat_op("]") {
            return Ok(Expr::List(Vec::new()));
        }
        let first = self.star_expr_or_test()?;
        self.display_tail("]", CompKind::List, first, Expr::List)
    }

    fn display_tail(
        &mut self,
        close: &str,
        kind: CompKind,
        first: Expr,
        build: fn(Vec<Expr>) -> Expr,
    ) -> ParseResult<Expr> {
        if self.at_kw("for") {
            let start = self.line();
            return self.closed_comprehension(kind, first, None, close, start);
        }
        let mut items = vec![first];
        if self.eat_op(",") {
            items.extend(self.items_until(close, Self::star_expr_or_test)?);
        } else {
            self.expect_op(close)?;
        }
        Ok(build(items))
    }

    fn brace(&mut self) -> ParseResult<Expr> {
        if self.eat_op("}") {
            return Ok(Expr::Dict(Vec::new()));
        }
        if self.eat_op("**") {
            let first = self.binary(0)?;
            return self.dict_rest(None, first);
        }
        let first = self.star_expr_or_test()?;
        if !self.eat_op(":") {
            return self.display_tail("}", CompKind::Set, first, Expr::Set);
        }
        let value = self.test()?;
        if self.at_kw("for") {
            let start = self.line();
            return self.closed_comprehension(CompKind::Dict, first, Some(value), "}", start);
        }
        self.dict_rest(Some(first), value)
    }

    fn closed_comprehension(
        &mut self,
        kind: CompKind,
        first: Expr,
        value: Option<Expr>,
        close: &str,
        start: u32,
    ) -> ParseResult<Expr> {
        let comp = self.comprehension(kind, first, value, start)?;
        self.expect_op(close)?;
        Ok(comp)
    }

    fn dict_rest(&mut self, key: Option<Expr>, value: Expr) -> ParseResult<Expr> {
        let mut items = vec![(key, value)];
        while self.eat_op(",") && !self.at_op("}") {
            if self.eat_op("**") {
                items.push((None, self.binary(0)?));
            } else {
                let key = self.test()?;
                self.expect_op(":")?;
                items.push((Some(key), self.test()?));
            }
        }
        self.expect_op("}")?;
        Ok(Expr::Dict(items))
    }

    /// The rest of a comprehension whose first expression started on line `start`.
    fn comprehension(&mut self, kind: CompKind, elt: Expr, value: Option<Expr>, start: u32) -> ParseResult<Expr> {
        if matches!(elt, Expr::Starred(_)) {
            return self.err("iterable unpacking cannot be used in comprehension");
        }
        let mut fors = Vec::new();
        while self.eat_kw("for") {
            let target = self.target_list()?;
            self.expect_kw("in")?;
            let iter = self.or_test()?;
            let mut ifs = Vec::new();
            while self.eat_kw("if") {
                ifs.push(if self.name_before(":=").is_some() { self.named_test()? } else { self.or_test()? });
            }
            fors.push(CompFor { target, iter, ifs });
        }
        if self.at_kw("async") {
            return self.err("async comprehensions are unsupported");
        }
        // The next token (its closing bracket, or what follows) bounds the lines it spans.
        let lines = (start, self.line());
        let native_items = std::cell::Cell::new(0);
        Ok(Expr::Comp(Rc::new(Comp { kind, elt, value, fors, scope: ScopeInfo::default(), lines, native_items })))
    }

    fn strings(&mut self) -> ParseResult<Expr> {
        let mut parts: Vec<FPart> = Vec::new();
        let mut text = String::new();
        let mut bytes: Option<Vec<u8>> = None;
        let mut any_text = false;
        let mut any_format = false;
        while let Tok::Str(token) = self.tok().clone() {
            self.advance(1);
            match token {
                StrTok::Text(value) => {
                    any_text = true;
                    text.push_str(&value);
                }
                StrTok::Bytes(value) => bytes.get_or_insert_with(Vec::new).extend(value),
                StrTok::Format { body, raw, line } => {
                    any_format = true;
                    if !text.is_empty() {
                        parts.push(FPart::Lit(Text::from(std::mem::take(&mut text))));
                    }
                    parts.extend(parse_fstring(&body, raw, line).map_err(|m| (line, m))?);
                }
            }
        }
        if let Some(bytes) = bytes {
            return if any_text || any_format {
                self.err("cannot mix bytes and nonbytes literals")
            } else {
                Ok(Expr::Const(Value::Bytes(Shared::from(bytes))))
            };
        }
        if !any_format {
            return Ok(Expr::Const(Value::str(&text)));
        }
        if !text.is_empty() {
            parts.push(FPart::Lit(Text::from(text)));
        }
        Ok(Expr::FStr(parts))
    }
}

/// `ClassVar[...]`, `InitVar[...]` and their qualified forms.
fn special_annotation(expr: &Expr) -> bool {
    let base = if let Expr::Sub(base, _) = expr { base } else { expr };
    match base {
        Expr::Name(n) => matches!(&*n.id, "ClassVar" | "InitVar"),
        Expr::Attr(_, attr) => matches!(&*attr.id, "ClassVar" | "InitVar"),
        _ => false,
    }
}

fn check_target(expr: &Expr, allow_starred: bool) -> Result<(), String> {
    match expr {
        Expr::Sub(object, _) if matches!(&**object, Expr::Attr(_, name) if super::attrs::is_snapshot(&name.id)) => {
            Err("assignment to an item of __dict__ is unsupported".into())
        }
        Expr::Name(_) | Expr::Attr(..) | Expr::Sub(..) => Ok(()),
        Expr::Tuple(items) | Expr::List(items) => {
            let mut stars = 0usize;
            for item in items {
                if let Expr::Starred(inner) = item {
                    stars = stars.saturating_add(1);
                    if !allow_starred {
                        return Err("starred assignment target is not allowed here".into());
                    }
                    check_target(inner, false)?;
                } else {
                    check_target(item, true)?;
                }
            }
            if stars > 1 { Err("multiple starred expressions in assignment".into()) } else { Ok(()) }
        }
        _ => Err("cannot assign to expression".into()),
    }
}

/// Parses a replacement field's expression, which starts on `line`.
fn parse_expression(source: &str, line: u32) -> Result<Expr, String> {
    let mut tokens = tokenize(&format!("({source}\n)")).map_err(|(_, m)| m)?;
    for token in &mut tokens {
        token.line = token.line.saturating_add(line).saturating_sub(1);
    }
    let mut parser = Parser::new(tokens);
    let parse = |p: &mut Parser| -> ParseResult<Expr> {
        p.expect_op("(")?;
        let expr = p.star_expressions()?;
        p.expect_op(")")?;
        Ok(expr)
    };
    let expr = parse(&mut parser).map_err(|(_, m)| m)?;
    if matches!(parser.tok(), Tok::Newline | Tok::Eof) { Ok(expr) } else { Err("invalid f-string expression".into()) }
}

/// Character cursor over an f-string body.
struct Cursor {
    chars: Vec<char>,
    pos: usize,
    /// The line of the character at `counted`.
    line: u32,
    counted: usize,
}

impl Cursor {
    fn peek(&self, offset: usize) -> Option<char> {
        self.chars.get(self.pos.saturating_add(offset)).copied()
    }

    /// The line the cursor is on.
    fn line(&mut self) -> u32 {
        let passed = self.chars.get(self.counted..self.pos).unwrap_or_default();
        let ends = passed.iter().filter(|c| **c == '\n').count();
        self.line = self.line.saturating_add(u32::try_from(ends).unwrap_or(u32::MAX));
        self.counted = self.pos;
        self.line
    }

    const fn bump(&mut self, n: usize) {
        self.pos = self.pos.saturating_add(n);
    }

    fn text(&self, start: usize, end: usize) -> String {
        self.chars.get(start..end).unwrap_or_default().iter().collect()
    }

    fn skip_whitespace(&mut self) {
        while self.peek(0).is_some_and(char::is_whitespace) {
            self.bump(1);
        }
    }
}

fn flush_literal(literal: &mut String, parts: &mut Vec<FPart>, raw: bool, line: u32) -> Result<(), String> {
    let text = if raw { std::mem::take(literal) } else { unescape(&std::mem::take(literal), false, line)? };
    if !text.is_empty() {
        parts.push(FPart::Lit(Text::from(text)));
    }
    Ok(())
}

pub fn parse_fstring(body: &str, raw: bool, line: u32) -> Result<Vec<FPart>, String> {
    let mut cur = Cursor { chars: body.chars().collect(), pos: 0, line, counted: 0 };
    let mut parts = Vec::new();
    let mut literal = String::new();
    while let Some(c) = cur.peek(0) {
        match (c, cur.peek(1)) {
            ('\\', Some('N')) if !raw => return Err("named unicode escapes are unsupported".into()),
            ('\\', Some(next)) if !raw => {
                literal.push(c);
                literal.push(next);
                cur.bump(2);
            }
            ('{', Some('{')) | ('}', Some('}')) => {
                literal.push(c);
                cur.bump(2);
            }
            ('{', _) => {
                flush_literal(&mut literal, &mut parts, raw, line)?;
                cur.bump(1);
                parts.push(parse_field(&mut cur, raw)?);
            }
            ('}', _) => return Err("f-string: single '}' is not allowed".into()),
            _ => {
                literal.push(c);
                cur.bump(1);
            }
        }
    }
    flush_literal(&mut literal, &mut parts, raw, line)?;
    Ok(parts)
}

/// Whether the `=` at the cursor is the `{expr=}` debugging specifier.
fn is_debug_equals(cur: &Cursor, start: usize) -> bool {
    let prev = if cur.pos > start { cur.chars.get(cur.pos.saturating_sub(1)).copied() } else { None };
    if cur.peek(1) == Some('=') || matches!(prev, Some('=' | '!' | '<' | '>' | ':')) {
        return false;
    }
    let mut ahead = Cursor { chars: cur.chars.clone(), pos: cur.pos.saturating_add(1), ..*cur };
    ahead.skip_whitespace();
    matches!(ahead.peek(0), Some('}' | '!' | ':'))
}

/// Advance to the end of a replacement field's expression.
fn scan_expression(cur: &mut Cursor, start: usize) {
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    while let Some(c) = cur.peek(0) {
        if let Some(q) = quote {
            cur.bump(if c == '\\' { 2 } else { 1 });
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '(' | '[' | '{' => depth = depth.saturating_add(1),
            ')' | ']' => depth = depth.saturating_sub(1),
            '}' if depth > 0 => depth = depth.saturating_sub(1),
            '}' | ':' if depth == 0 => return,
            '!' if depth == 0 && cur.peek(1) != Some('=') => return,
            '=' if depth == 0 && is_debug_equals(cur, start) => return,
            '=' if cur.peek(1) == Some('=') => cur.bump(1),
            _ => {}
        }
        cur.bump(1);
    }
}

fn parse_field(cur: &mut Cursor, raw: bool) -> Result<FPart, String> {
    let (start, line) = (cur.pos, cur.line());
    scan_expression(cur, start);
    if cur.peek(0).is_none() {
        return Err("f-string: expecting '}'".into());
    }
    let expr_text = cur.text(start, cur.pos);
    if expr_text.trim().is_empty() {
        return Err("f-string: valid expression required".into());
    }
    let expr = parse_expression(&expr_text, line)?;
    let debug = if cur.peek(0) == Some('=') {
        cur.bump(1);
        cur.skip_whitespace();
        Some(Text::from(cur.text(start, cur.pos)))
    } else {
        None
    };
    let mut conversion = None;
    if cur.peek(0) == Some('!') {
        let kind = cur.peek(1).ok_or("f-string: missing conversion")?;
        if !matches!(kind, 's' | 'r' | 'a') {
            return Err("f-string: invalid conversion character".into());
        }
        conversion = Some(kind);
        cur.bump(2);
    }
    let spec = if cur.peek(0) == Some(':') {
        cur.bump(1);
        let (spec_start, line) = (cur.pos, cur.line());
        let mut nested = 0usize;
        while let Some(c) = cur.peek(0) {
            match c {
                '{' => nested = nested.saturating_add(1),
                '}' if nested > 0 => nested = nested.saturating_sub(1),
                '}' => break,
                _ => {}
            }
            cur.bump(1);
        }
        Some(parse_fstring(&cur.text(spec_start, cur.pos), raw, line)?)
    } else {
        None
    };
    if cur.peek(0) != Some('}') {
        return Err("f-string: expecting '}'".into());
    }
    cur.bump(1);
    if debug.is_some() && conversion.is_none() && spec.is_none() {
        conversion = Some('r');
    }
    Ok(FPart::Field { expr, conversion, spec, debug })
}

/// What runs from `CPython`'s source can be parsed, function by function.
#[test]
fn library_functions_can_be_parsed() -> Result<(), Box<dyn std::error::Error>> {
    let find = "import os; print(os.path.dirname(os.__file__))";
    let output = std::process::Command::new("python3").args(["-c", find]).output()?;
    let directory = String::from_utf8(output.stdout)?;
    for name in ["argparse", "textwrap"] {
        let source = crate::read_source(std::path::Path::new(&format!("{}/{name}.py", directory.trim())))?;
        let failed = |(line, reason): (u32, String)| format!("{name}.py:{line}: {reason}");
        parse_module_at(&source, 1, true, "").map_err(failed)?;
        let mut bodies = 0;
        for token in tokenize_library(&source, 1).map_err(failed)? {
            if let Tok::Later(later) = &token.tok {
                parse_body(&source, later).map_err(failed)?;
                bodies += 1;
            }
        }
        if bodies < 10 {
            return Err(format!("only {bodies} functions of {name} are parsed later").into());
        }
    }
    Ok(())
}
