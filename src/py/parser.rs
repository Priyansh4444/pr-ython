//! Recursive-descent parser for the supported Python grammar.
//! Anything outside the subset is a parse error, which routes the program to CPython.

use super::ast::*;
use super::lexer::{tokenize, unescape, StrTok, Tok, Token};
use super::value::Value;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub type ParseResult<T> = Result<T, (u32, String)>;

const KEYWORDS: [&str; 35] = [
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue",
    "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import",
    "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while",
    "with", "yield",
];

pub fn parse_module(source: &str) -> ParseResult<Module> {
    let tokens = tokenize(source)?;
    let mut parser = Parser { tokens, pos: 0 };
    let mut body = Vec::new();
    while !parser.at(&Tok::Eof) {
        if parser.eat(&Tok::Newline) {
            continue;
        }
        parser.statement(&mut body)?;
    }
    Ok(Module {
        body,
        scope: ScopeInfo::default(),
    })
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

fn is_keyword(name: &str) -> bool {
    KEYWORDS.contains(&name)
}

impl Parser {
    fn tok(&self) -> &Tok {
        &self.tokens[self.pos].tok
    }

    fn tok_at(&self, offset: usize) -> &Tok {
        let index = (self.pos + offset).min(self.tokens.len() - 1);
        &self.tokens[index].tok
    }

    fn line(&self) -> u32 {
        self.tokens[self.pos].line
    }

    fn err<T>(&self, message: impl Into<String>) -> ParseResult<T> {
        Err((self.line(), message.into()))
    }

    fn at(&self, tok: &Tok) -> bool {
        self.tok() == tok
    }

    fn eat(&mut self, tok: &Tok) -> bool {
        if self.at(tok) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn at_op(&self, op: &str) -> bool {
        matches!(self.tok(), Tok::Op(o) if *o == op)
    }

    fn eat_op(&mut self, op: &str) -> bool {
        if self.at_op(op) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect_op(&mut self, op: &str) -> ParseResult<()> {
        if self.eat_op(op) {
            Ok(())
        } else {
            self.err(format!("expected '{op}'"))
        }
    }

    fn at_kw(&self, kw: &str) -> bool {
        matches!(self.tok(), Tok::Name(n) if &**n == kw)
    }

    fn eat_kw(&mut self, kw: &str) -> bool {
        if self.at_kw(kw) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect_kw(&mut self, kw: &str) -> ParseResult<()> {
        if self.eat_kw(kw) {
            Ok(())
        } else {
            self.err(format!("expected '{kw}'"))
        }
    }

    fn ident(&mut self) -> ParseResult<Rc<str>> {
        match self.tok() {
            Tok::Name(n) if !is_keyword(n) => {
                let n = n.clone();
                self.pos += 1;
                Ok(n)
            }
            _ => self.err("expected a name"),
        }
    }

    // ---------------------------------------------------------------- statements

    fn statement(&mut self, out: &mut Vec<Stmt>) -> ParseResult<()> {
        let line = self.line();
        if self.at_op("@") {
            let mut decorators = Vec::new();
            while self.eat_op("@") {
                decorators.push(self.named_test()?);
                if !self.eat(&Tok::Newline) {
                    return self.err("expected a newline after a decorator");
                }
            }
            let line = self.line();
            let mut inner = Vec::new();
            if !(self.at_kw("def") || self.at_kw("class")) {
                return self.err("decorators must precede def or class");
            }
            self.statement(&mut inner)?;
            let Some(mut stmt) = inner.pop() else {
                return self.err("expected a definition");
            };
            match &mut stmt.kind {
                StmtKind::Def(_, _, decs) => *decs = decorators,
                StmtKind::Class(_, def) => match Rc::get_mut(def) {
                    Some(def) => def.decorators = decorators,
                    None => return self.err("internal decorator error"),
                },
                _ => return self.err("decorators must precede def or class"),
            }
            stmt.line = line;
            out.push(stmt);
            return Ok(());
        }
        let Tok::Name(word) = self.tok().clone() else {
            return self.simple_statements(out);
        };
        let kind = match &*word {
            "if" => {
                self.pos += 1;
                self.if_rest()?
            }
            "while" => {
                self.pos += 1;
                let cond = self.named_test()?;
                let body = self.block()?;
                let orelse = self.else_block()?;
                StmtKind::While(cond, body, orelse)
            }
            "for" => {
                self.pos += 1;
                let target = self.target_list()?;
                self.expect_kw("in")?;
                let iter = self.star_expressions()?;
                let body = self.block()?;
                let orelse = self.else_block()?;
                StmtKind::For(target, iter, body, orelse)
            }
            "try" => {
                self.pos += 1;
                self.try_rest()?
            }
            "with" => {
                self.pos += 1;
                if self.at_op("(") {
                    return self.err("parenthesized with-items are unsupported");
                }
                let mut items = Vec::new();
                loop {
                    let context = self.test()?;
                    let target = if self.eat_kw("as") {
                        Some(self.target()?)
                    } else {
                        None
                    };
                    items.push((context, target));
                    if !self.eat_op(",") {
                        break;
                    }
                }
                let body = self.block()?;
                StmtKind::With(items, body)
            }
            "def" => {
                self.pos += 1;
                let name = self.ident()?;
                self.expect_op("(")?;
                let mut def = self.params(")", name.clone(), false)?;
                self.expect_op(")")?;
                if self.eat_op("->") {
                    self.test()?;
                }
                def.body = self.block()?;
                StmtKind::Def(Name::new(name), Rc::new(def), Vec::new())
            }
            "class" => {
                self.pos += 1;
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
                let body = self.block()?;
                let mut fields = Vec::new();
                for stmt in &body {
                    if let StmtKind::AnnAssign(Expr::Name(n), _, classvar) = &stmt.kind {
                        fields.push((n.id.clone(), *classvar));
                    }
                }
                StmtKind::Class(
                    Name::new(name.clone()),
                    Rc::new(ClassDef {
                        name,
                        bases,
                        keywords,
                        body,
                        scope: ScopeInfo::default(),
                        decorators: Vec::new(),
                        slot_names: RefCell::new(Vec::new()),
                        fields,
                        nested: Cell::new(false),
                    }),
                )
            }
            "async" | "match" if self.class_like() => {
                return self.err(format!("'{word}' statements are unsupported"));
            }
            _ => return self.simple_statements(out),
        };
        out.push(Stmt { line, kind });
        Ok(())
    }

    fn class_like(&self) -> bool {
        match self.tok() {
            Tok::Name(n) if &**n == "match" => {
                // `match` is a soft keyword: a statement only if the line ends in ':'.
                !matches!(self.tok_at(1), Tok::Op("=" | "." | "(" | "[" | ",") | Tok::Newline)
            }
            _ => true,
        }
    }

    fn if_rest(&mut self) -> ParseResult<StmtKind> {
        let cond = self.named_test()?;
        let body = self.block()?;
        let orelse = if self.at_kw("elif") {
            let line = self.line();
            self.pos += 1;
            vec![Stmt {
                line,
                kind: self.if_rest()?,
            }]
        } else {
            self.else_block()?
        };
        Ok(StmtKind::If(cond, body, orelse))
    }

    fn else_block(&mut self) -> ParseResult<Vec<Stmt>> {
        if self.eat_kw("else") {
            self.block()
        } else {
            Ok(Vec::new())
        }
    }

    fn try_rest(&mut self) -> ParseResult<StmtKind> {
        let body = self.block()?;
        let mut handlers = Vec::new();
        while self.eat_kw("except") {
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
            let handler_body = self.block()?;
            handlers.push(ExceptClause {
                kind,
                name,
                body: handler_body,
            });
        }
        let orelse = if !handlers.is_empty() {
            self.else_block()?
        } else {
            Vec::new()
        };
        let finally = if self.eat_kw("finally") {
            self.block()?
        } else {
            Vec::new()
        };
        if handlers.is_empty() && finally.is_empty() {
            return self.err("expected 'except' or 'finally' block");
        }
        Ok(StmtKind::Try {
            body,
            handlers,
            orelse,
            finally,
        })
    }

    fn block(&mut self) -> ParseResult<Vec<Stmt>> {
        self.expect_op(":")?;
        let mut body = Vec::new();
        if self.eat(&Tok::Newline) {
            if !self.eat(&Tok::Indent) {
                return self.err("expected an indented block");
            }
            while !self.eat(&Tok::Dedent) {
                if self.at(&Tok::Eof) {
                    return self.err("unexpected end of file");
                }
                self.statement(&mut body)?;
            }
        } else {
            self.simple_statements(&mut body)?;
        }
        Ok(body)
    }

    fn simple_statements(&mut self, out: &mut Vec<Stmt>) -> ParseResult<()> {
        loop {
            let line = self.line();
            let kind = self.small_statement()?;
            out.push(Stmt { line, kind });
            if !self.eat_op(";") {
                break;
            }
            if self.at(&Tok::Newline) {
                break;
            }
        }
        if !self.eat(&Tok::Newline) {
            return self.err("invalid syntax");
        }
        Ok(())
    }

    fn small_statement(&mut self) -> ParseResult<StmtKind> {
        if let Tok::Name(word) = self.tok().clone() {
            match &*word {
                "pass" => {
                    self.pos += 1;
                    return Ok(StmtKind::Pass);
                }
                "break" => {
                    self.pos += 1;
                    return Ok(StmtKind::Break);
                }
                "continue" => {
                    self.pos += 1;
                    return Ok(StmtKind::Continue);
                }
                "return" => {
                    self.pos += 1;
                    let value = if self.at_simple_end() {
                        None
                    } else {
                        Some(self.star_expressions()?)
                    };
                    return Ok(StmtKind::Return(value));
                }
                "raise" => {
                    self.pos += 1;
                    if self.at_simple_end() {
                        return Ok(StmtKind::Raise(None, None));
                    }
                    let exc = self.test()?;
                    let cause = if self.eat_kw("from") {
                        Some(self.test()?)
                    } else {
                        None
                    };
                    return Ok(StmtKind::Raise(Some(exc), cause));
                }
                "global" | "nonlocal" => {
                    self.pos += 1;
                    let mut names = vec![self.ident()?];
                    while self.eat_op(",") {
                        names.push(self.ident()?);
                    }
                    return Ok(if &*word == "global" {
                        StmtKind::Global(names)
                    } else {
                        StmtKind::Nonlocal(names)
                    });
                }
                "del" => {
                    self.pos += 1;
                    let mut targets = vec![self.target()?];
                    while self.eat_op(",") {
                        if self.at_simple_end() {
                            break;
                        }
                        targets.push(self.target()?);
                    }
                    return Ok(StmtKind::Del(targets));
                }
                "assert" => {
                    self.pos += 1;
                    let test = self.test()?;
                    if matches!(&test, Expr::Tuple(items) if !items.is_empty()) {
                        return self.err("assertion on a tuple emits a SyntaxWarning");
                    }
                    let msg = if self.eat_op(",") {
                        Some(self.test()?)
                    } else {
                        None
                    };
                    return Ok(StmtKind::Assert(test, msg));
                }
                "import" => {
                    self.pos += 1;
                    let mut names = Vec::new();
                    loop {
                        let module = self.dotted()?;
                        if self.eat_kw("as") {
                            names.push((module, Name::new(self.ident()?), true));
                        } else {
                            let top: Rc<str> = Rc::from(module.split('.').next().unwrap());
                            names.push((module, Name::new(top), false));
                        }
                        if !self.eat_op(",") {
                            break;
                        }
                    }
                    return Ok(StmtKind::Import(names));
                }
                "from" => {
                    self.pos += 1;
                    if self.at_op(".") || self.at_op("...") {
                        return self.err("relative imports are unsupported");
                    }
                    let module = self.dotted()?;
                    self.expect_kw("import")?;
                    if self.at_op("*") {
                        return self.err("star imports are unsupported");
                    }
                    let paren = self.eat_op("(");
                    let mut names = Vec::new();
                    loop {
                        if paren && self.at_op(")") {
                            break;
                        }
                        let name = self.ident()?;
                        let bound = if self.eat_kw("as") {
                            self.ident()?
                        } else {
                            name.clone()
                        };
                        names.push((name, Name::new(bound)));
                        if !self.eat_op(",") {
                            break;
                        }
                    }
                    if paren {
                        self.expect_op(")")?;
                    }
                    return Ok(StmtKind::ImportFrom(module, names));
                }
                _ => {}
            }
        }
        let first = self.star_expressions()?;
        if let Tok::Op(op) = self.tok().clone() {
            let aug = match op {
                "+=" => Some(BinOp::Add),
                "-=" => Some(BinOp::Sub),
                "*=" => Some(BinOp::Mul),
                "/=" => Some(BinOp::Div),
                "//=" => Some(BinOp::FloorDiv),
                "%=" => Some(BinOp::Mod),
                "**=" => Some(BinOp::Pow),
                "<<=" => Some(BinOp::LShift),
                ">>=" => Some(BinOp::RShift),
                "&=" => Some(BinOp::BitAnd),
                "|=" => Some(BinOp::BitOr),
                "^=" => Some(BinOp::BitXor),
                _ => None,
            };
            if let Some(aug) = aug {
                self.pos += 1;
                check_target(&first, false).map_err(|m| (self.line(), m))?;
                if matches!(first, Expr::Tuple(_) | Expr::List(_)) {
                    return self.err("illegal expression for augmented assignment");
                }
                let value = self.star_expressions()?;
                return Ok(StmtKind::AugAssign(first, aug, value));
            }
            if op == ":" {
                self.pos += 1;
                check_target(&first, false).map_err(|m| (self.line(), m))?;
                if matches!(first, Expr::Tuple(_) | Expr::List(_)) {
                    return self.err("only single target can be annotated");
                }
                let annotation = self.test()?;
                let classvar = special_annotation(&annotation);
                let value = if self.eat_op("=") {
                    Some(self.star_expressions()?)
                } else {
                    None
                };
                return Ok(StmtKind::AnnAssign(first, value, classvar));
            }
            if op == "=" {
                let mut targets = vec![first];
                let mut value;
                loop {
                    self.expect_op("=")?;
                    value = self.star_expressions()?;
                    if !self.at_op("=") {
                        break;
                    }
                    targets.push(value);
                }
                for target in &targets {
                    check_target(target, true).map_err(|m| (self.line(), m))?;
                }
                return Ok(StmtKind::Assign(targets, value));
            }
        }
        if matches!(first, Expr::Starred(_)) {
            return self.err("can't use starred expression here");
        }
        Ok(StmtKind::Expr(first))
    }

    fn at_simple_end(&self) -> bool {
        matches!(self.tok(), Tok::Newline | Tok::Eof | Tok::Op(";"))
    }

    fn dotted(&mut self) -> ParseResult<Rc<str>> {
        let mut name = self.ident()?.to_string();
        while self.eat_op(".") {
            name.push('.');
            name.push_str(&self.ident()?);
        }
        Ok(Rc::from(name))
    }

    /// Parameters for `def` (closed by ')') or `lambda` (closed by ':').
    fn params(&mut self, close: &str, name: Rc<str>, lambda: bool) -> ParseResult<FuncDef> {
        let mut def = FuncDef {
            name,
            params: Vec::new(),
            vararg: None,
            positional: 0,
            kwarg: None,
            body: Vec::new(),
            scope: ScopeInfo::default(),
            is_lambda: lambda,
        };
        let mut keyword_only = false;
        let mut seen_default = false;
        while !self.at_op(close) {
            if self.eat_op("**") {
                def.kwarg = Some(Name::new(self.ident()?));
                if !lambda && self.eat_op(":") {
                    self.test()?;
                }
                self.eat_op(",");
                break;
            }
            if self.eat_op("/") {
                // Positional-only marker; accepted and treated as ordinary parameters.
            } else if self.eat_op("*") {
                if keyword_only {
                    return self.err("duplicate '*' in parameters");
                }
                keyword_only = true;
                if !self.at_op(",") {
                    def.vararg = Some(Name::new(self.ident()?));
                    if !lambda && self.eat_op(":") {
                        self.test()?;
                    }
                }
            } else {
                let param = self.ident()?;
                if def.params.iter().any(|p| p.name.id == param) {
                    return self.err("duplicate argument in function definition");
                }
                if !lambda && self.eat_op(":") {
                    self.test()?;
                }
                let default = if self.eat_op("=") {
                    seen_default = true;
                    Some(self.test()?)
                } else {
                    if seen_default && !keyword_only {
                        return self.err("parameter without a default follows parameter with a default");
                    }
                    None
                };
                def.params.push(Param {
                    name: Name::new(param),
                    default,
                });
                if !keyword_only {
                    def.positional += 1;
                }
            }
            if !self.eat_op(",") {
                break;
            }
        }
        Ok(def)
    }

    // ---------------------------------------------------------------- expressions

    /// A comma-separated expression list that may contain starred items; a bare
    /// trailing comma creates a tuple.
    fn star_expressions(&mut self) -> ParseResult<Expr> {
        let first = self.star_expr_or_test()?;
        if !self.at_op(",") {
            return Ok(first);
        }
        let mut items = vec![first];
        while self.eat_op(",") {
            if self.expr_end() {
                break;
            }
            items.push(self.star_expr_or_test()?);
        }
        Ok(Expr::Tuple(items))
    }

    fn expr_end(&self) -> bool {
        match self.tok() {
            Tok::Newline | Tok::Eof => true,
            Tok::Op(op) => matches!(
                *op,
                ")" | "]" | "}" | "=" | ":" | ";" | "+=" | "-=" | "*=" | "/=" | "//=" | "%=" | "**="
                    | "<<=" | ">>=" | "&=" | "|=" | "^=" | "@="
            ),
            Tok::Name(n) => &**n == "in",
            _ => false,
        }
    }

    fn star_expr_or_test(&mut self) -> ParseResult<Expr> {
        if self.eat_op("*") {
            return Ok(Expr::Starred(Box::new(self.bitor()?)));
        }
        self.named_test()
    }

    /// Assignment and loop target lists, parsed at bitwise-or precedence.
    fn target_list(&mut self) -> ParseResult<Expr> {
        let first = self.target_item()?;
        let expr = if self.at_op(",") {
            let mut items = vec![first];
            while self.eat_op(",") {
                if self.at_kw("in") || self.at_op("=") {
                    break;
                }
                items.push(self.target_item()?);
            }
            Expr::Tuple(items)
        } else {
            first
        };
        check_target(&expr, true).map_err(|m| (self.line(), m))?;
        Ok(expr)
    }

    fn target_item(&mut self) -> ParseResult<Expr> {
        if self.eat_op("*") {
            return Ok(Expr::Starred(Box::new(self.bitor()?)));
        }
        self.bitor()
    }

    fn target(&mut self) -> ParseResult<Expr> {
        let expr = self.bitor()?;
        check_target(&expr, true).map_err(|m| (self.line(), m))?;
        Ok(expr)
    }

    fn named_test(&mut self) -> ParseResult<Expr> {
        if let Tok::Name(n) = self.tok().clone()
            && !is_keyword(&n)
            && matches!(self.tok_at(1), Tok::Op(":="))
        {
            self.pos += 2;
            let value = self.test()?;
            return Ok(Expr::Walrus(Name::new(n), Box::new(value)));
        }
        self.test()
    }

    fn test(&mut self) -> ParseResult<Expr> {
        if self.at_kw("lambda") {
            self.pos += 1;
            let mut def = self.params(":", Rc::from("<lambda>"), true)?;
            self.expect_op(":")?;
            let line = self.line();
            let body = self.test()?;
            def.body = vec![Stmt {
                line,
                kind: StmtKind::Return(Some(body)),
            }];
            return Ok(Expr::Lambda(Rc::new(def)));
        }
        let expr = self.or_test()?;
        if self.at_kw("if") {
            self.pos += 1;
            let cond = self.or_test()?;
            self.expect_kw("else")?;
            let other = self.test()?;
            return Ok(Expr::IfExp(Box::new(cond), Box::new(expr), Box::new(other)));
        }
        Ok(expr)
    }

    fn or_test(&mut self) -> ParseResult<Expr> {
        let mut left = self.and_test()?;
        while self.eat_kw("or") {
            let right = self.and_test()?;
            left = Expr::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn and_test(&mut self) -> ParseResult<Expr> {
        let mut left = self.not_test()?;
        while self.eat_kw("and") {
            let right = self.not_test()?;
            left = Expr::And(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn not_test(&mut self) -> ParseResult<Expr> {
        if self.eat_kw("not") {
            let operand = self.not_test()?;
            return Ok(Expr::Unary(UnaryOp::Not, Box::new(operand)));
        }
        self.comparison()
    }

    fn comparison(&mut self) -> ParseResult<Expr> {
        let left = self.bitor()?;
        let mut ops = Vec::new();
        loop {
            let op = match self.tok() {
                Tok::Op("==") => CmpOp::Eq,
                Tok::Op("!=") => CmpOp::Ne,
                Tok::Op("<") => CmpOp::Lt,
                Tok::Op("<=") => CmpOp::Le,
                Tok::Op(">") => CmpOp::Gt,
                Tok::Op(">=") => CmpOp::Ge,
                Tok::Name(n) if &**n == "in" => CmpOp::In,
                Tok::Name(n) if &**n == "is" => {
                    if matches!(self.tok_at(1), Tok::Name(m) if &**m == "not") {
                        self.pos += 1;
                        CmpOp::IsNot
                    } else {
                        CmpOp::Is
                    }
                }
                Tok::Name(n)
                    if &**n == "not" && matches!(self.tok_at(1), Tok::Name(m) if &**m == "in") =>
                {
                    self.pos += 1;
                    CmpOp::NotIn
                }
                _ => break,
            };
            self.pos += 1;
            ops.push((op, self.bitor()?));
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
        Ok(Expr::Compare(Box::new(left), ops))
    }

    fn binary_level(
        &mut self,
        ops: &[(&str, BinOp)],
        next: fn(&mut Self) -> ParseResult<Expr>,
    ) -> ParseResult<Expr> {
        let mut left = next(self)?;
        'outer: loop {
            for (text, op) in ops {
                if self.at_op(text) {
                    self.pos += 1;
                    let right = next(self)?;
                    left = Expr::Bin(*op, Box::new(left), Box::new(right));
                    continue 'outer;
                }
            }
            return Ok(left);
        }
    }

    fn bitor(&mut self) -> ParseResult<Expr> {
        self.binary_level(&[("|", BinOp::BitOr)], Self::bitxor)
    }

    fn bitxor(&mut self) -> ParseResult<Expr> {
        self.binary_level(&[("^", BinOp::BitXor)], Self::bitand)
    }

    fn bitand(&mut self) -> ParseResult<Expr> {
        self.binary_level(&[("&", BinOp::BitAnd)], Self::shift)
    }

    fn shift(&mut self) -> ParseResult<Expr> {
        self.binary_level(&[("<<", BinOp::LShift), (">>", BinOp::RShift)], Self::arith)
    }

    fn arith(&mut self) -> ParseResult<Expr> {
        self.binary_level(&[("+", BinOp::Add), ("-", BinOp::Sub)], Self::term)
    }

    fn term(&mut self) -> ParseResult<Expr> {
        self.binary_level(
            &[
                ("*", BinOp::Mul),
                ("//", BinOp::FloorDiv),
                ("/", BinOp::Div),
                ("%", BinOp::Mod),
                ("@", BinOp::MatMul),
            ],
            Self::factor,
        )
    }

    fn factor(&mut self) -> ParseResult<Expr> {
        let op = match self.tok() {
            Tok::Op("-") => UnaryOp::Neg,
            Tok::Op("+") => UnaryOp::Pos,
            Tok::Op("~") => UnaryOp::Invert,
            _ => return self.power(),
        };
        self.pos += 1;
        let operand = self.factor()?;
        // Fold negative literals so `-9223372036854775808`-style constants stay simple.
        if op == UnaryOp::Neg {
            if let Expr::Const(Value::Int(v)) = &operand {
                return Ok(Expr::Const(Value::Int(-v)));
            }
            if let Expr::Const(Value::Float(v)) = &operand {
                return Ok(Expr::Const(Value::Float(-v)));
            }
        }
        Ok(Expr::Unary(op, Box::new(operand)))
    }

    fn power(&mut self) -> ParseResult<Expr> {
        if self.at_kw("await") {
            return self.err("await is unsupported");
        }
        let base = self.primary()?;
        if self.eat_op("**") {
            let exponent = self.factor()?;
            return Ok(Expr::Bin(BinOp::Pow, Box::new(base), Box::new(exponent)));
        }
        Ok(base)
    }

    fn primary(&mut self) -> ParseResult<Expr> {
        let mut expr = self.atom()?;
        loop {
            if self.eat_op(".") {
                let name = match self.tok() {
                    Tok::Name(n) => n.clone(),
                    _ => return self.err("expected attribute name"),
                };
                self.pos += 1;
                expr = Expr::Attr(Box::new(expr), name);
            } else if self.eat_op("(") {
                if matches!(
                    expr,
                    Expr::Const(_) | Expr::Tuple(_) | Expr::List(_) | Expr::Dict(_) | Expr::Set(_) | Expr::FStr(_) | Expr::Comp(_)
                ) {
                    return self.err("calling a literal emits a SyntaxWarning");
                }
                let args = self.call_args()?;
                expr = Expr::Call(Box::new(expr), args);
            } else if self.eat_op("[") {
                let index = self.subscript_list()?;
                self.expect_op("]")?;
                expr = Expr::Sub(Box::new(expr), Box::new(index));
            } else {
                return Ok(expr);
            }
        }
    }

    fn call_args(&mut self) -> ParseResult<Vec<Arg>> {
        let mut args = Vec::new();
        while !self.eat_op(")") {
            if self.eat_op("**") {
                args.push(Arg::StarStar(self.test()?));
            } else if self.eat_op("*") {
                args.push(Arg::Star(self.test()?));
            } else if let Tok::Name(n) = self.tok().clone()
                && !is_keyword(&n)
                && matches!(self.tok_at(1), Tok::Op("="))
            {
                self.pos += 2;
                args.push(Arg::Kw(n, self.test()?));
            } else {
                let value = self.named_test()?;
                if self.at_kw("for") {
                    let comp = self.comprehension(CompKind::Gen, value, None)?;
                    args.push(Arg::Pos(comp));
                } else {
                    args.push(Arg::Pos(value));
                }
            }
            if !self.eat_op(",") {
                self.expect_op(")")?;
                break;
            }
        }
        Ok(args)
    }

    fn subscript_list(&mut self) -> ParseResult<Expr> {
        let first = self.subscript()?;
        if !self.at_op(",") {
            return Ok(first);
        }
        let mut items = vec![first];
        while self.eat_op(",") {
            if self.at_op("]") {
                break;
            }
            items.push(self.subscript()?);
        }
        Ok(Expr::Tuple(items))
    }

    fn subscript(&mut self) -> ParseResult<Expr> {
        let lower = if self.at_op(":") {
            None
        } else {
            let value = self.named_test()?;
            if !self.at_op(":") {
                return Ok(value);
            }
            Some(Box::new(value))
        };
        self.expect_op(":")?;
        let upper = if self.at_op(":") || self.at_op("]") || self.at_op(",") {
            None
        } else {
            Some(Box::new(self.test()?))
        };
        let step = if self.eat_op(":") {
            if self.at_op("]") || self.at_op(",") {
                None
            } else {
                Some(Box::new(self.test()?))
            }
        } else {
            None
        };
        Ok(Expr::Slice(lower, upper, step))
    }

    fn atom(&mut self) -> ParseResult<Expr> {
        let token = self.tok().clone();
        match token {
            Tok::Int(v) => {
                self.pos += 1;
                Ok(Expr::Const(Value::Int(v)))
            }
            Tok::Float(v) => {
                self.pos += 1;
                Ok(Expr::Const(Value::Float(v)))
            }
            Tok::Str(_) => self.strings(),
            Tok::Name(n) => {
                self.pos += 1;
                match &*n {
                    "None" => Ok(Expr::Const(Value::None)),
                    "True" => Ok(Expr::Const(Value::Bool(true))),
                    "False" => Ok(Expr::Const(Value::Bool(false))),
                    _ if is_keyword(&n) => {
                        self.pos -= 1;
                        self.err(format!("unexpected keyword '{n}'"))
                    }
                    _ => Ok(Expr::Name(Name::new(n))),
                }
            }
            Tok::Op("...") => {
                self.pos += 1;
                Ok(Expr::Const(Value::Ellipsis))
            }
            Tok::Op("(") => {
                self.pos += 1;
                if self.eat_op(")") {
                    return Ok(Expr::Tuple(Vec::new()));
                }
                if self.at_kw("yield") {
                    return self.err("yield is unsupported");
                }
                let first = self.star_expr_or_test()?;
                if self.at_kw("for") {
                    let comp = self.comprehension(CompKind::Gen, first, None)?;
                    self.expect_op(")")?;
                    return Ok(comp);
                }
                if self.eat_op(")") {
                    if matches!(first, Expr::Starred(_)) {
                        return self.err("cannot use starred expression here");
                    }
                    return Ok(first);
                }
                let mut items = vec![first];
                while self.eat_op(",") {
                    if self.at_op(")") {
                        break;
                    }
                    items.push(self.star_expr_or_test()?);
                }
                self.expect_op(")")?;
                Ok(Expr::Tuple(items))
            }
            Tok::Op("[") => {
                self.pos += 1;
                if self.eat_op("]") {
                    return Ok(Expr::List(Vec::new()));
                }
                let first = self.star_expr_or_test()?;
                if self.at_kw("for") {
                    let comp = self.comprehension(CompKind::List, first, None)?;
                    self.expect_op("]")?;
                    return Ok(comp);
                }
                let mut items = vec![first];
                while self.eat_op(",") {
                    if self.at_op("]") {
                        break;
                    }
                    items.push(self.star_expr_or_test()?);
                }
                self.expect_op("]")?;
                Ok(Expr::List(items))
            }
            Tok::Op("{") => {
                self.pos += 1;
                if self.eat_op("}") {
                    return Ok(Expr::Dict(Vec::new()));
                }
                if self.eat_op("**") {
                    let first = self.bitor()?;
                    return self.dict_rest(None, first);
                }
                let first = self.star_expr_or_test()?;
                if self.eat_op(":") {
                    let value = self.test()?;
                    if self.at_kw("for") {
                        let comp = self.comprehension(CompKind::Dict, first, Some(value))?;
                        self.expect_op("}")?;
                        return Ok(comp);
                    }
                    return self.dict_rest(Some(first), value);
                }
                if self.at_kw("for") {
                    let comp = self.comprehension(CompKind::Set, first, None)?;
                    self.expect_op("}")?;
                    return Ok(comp);
                }
                let mut items = vec![first];
                while self.eat_op(",") {
                    if self.at_op("}") {
                        break;
                    }
                    items.push(self.star_expr_or_test()?);
                }
                self.expect_op("}")?;
                Ok(Expr::Set(items))
            }
            _ => self.err("invalid syntax"),
        }
    }

    fn dict_rest(&mut self, key: Option<Expr>, value: Expr) -> ParseResult<Expr> {
        let mut items = vec![(key, value)];
        while self.eat_op(",") {
            if self.at_op("}") {
                break;
            }
            if self.eat_op("**") {
                items.push((None, self.bitor()?));
            } else {
                let key = self.test()?;
                self.expect_op(":")?;
                items.push((Some(key), self.test()?));
            }
        }
        self.expect_op("}")?;
        Ok(Expr::Dict(items))
    }

    fn comprehension(&mut self, kind: CompKind, elt: Expr, value: Option<Expr>) -> ParseResult<Expr> {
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
                ifs.push(self.or_test_named()?);
            }
            fors.push(CompFor { target, iter, ifs });
        }
        if self.at_kw("async") {
            return self.err("async comprehensions are unsupported");
        }
        Ok(Expr::Comp(Rc::new(Comp {
            kind,
            elt,
            value,
            fors,
            scope: ScopeInfo::default(),
        })))
    }

    fn or_test_named(&mut self) -> ParseResult<Expr> {
        if let Tok::Name(n) = self.tok().clone()
            && !is_keyword(&n)
            && matches!(self.tok_at(1), Tok::Op(":="))
        {
            return self.named_test();
        }
        self.or_test()
    }

    fn strings(&mut self) -> ParseResult<Expr> {
        let mut parts: Vec<FPart> = Vec::new();
        let mut text = String::new();
        let mut bytes: Option<Vec<u8>> = None;
        let mut any_text = false;
        let mut any_format = false;
        while let Tok::Str(token) = self.tok().clone() {
            self.pos += 1;
            match token {
                StrTok::Text(value) => {
                    any_text = true;
                    text.push_str(&value);
                }
                StrTok::Bytes(value) => bytes.get_or_insert_with(Vec::new).extend(value),
                StrTok::Format { body, raw, line } => {
                    any_format = true;
                    if !text.is_empty() {
                        parts.push(FPart::Lit(Rc::from(std::mem::take(&mut text))));
                    }
                    parts.extend(parse_fstring(&body, raw, line).map_err(|m| (line, m))?);
                }
            }
        }
        if let Some(bytes) = bytes {
            if any_text || any_format {
                return self.err("cannot mix bytes and nonbytes literals");
            }
            return Ok(Expr::Const(Value::Bytes(Rc::from(bytes))));
        }
        if !any_format {
            return Ok(Expr::Const(Value::str(&text)));
        }
        if !text.is_empty() {
            parts.push(FPart::Lit(Rc::from(text)));
        }
        Ok(Expr::FStr(parts))
    }
}

/// `ClassVar[...]`, `InitVar[...]` and their qualified forms.
fn special_annotation(expr: &Expr) -> bool {
    let base = match expr {
        Expr::Sub(base, _) => base,
        other => other,
    };
    match base {
        Expr::Name(n) => matches!(&*n.id, "ClassVar" | "InitVar"),
        Expr::Attr(_, attr) => matches!(&**attr, "ClassVar" | "InitVar"),
        _ => false,
    }
}

fn check_target(expr: &Expr, allow_starred: bool) -> Result<(), String> {
    match expr {
        Expr::Name(_) | Expr::Attr(..) | Expr::Sub(..) => Ok(()),
        Expr::Tuple(items) | Expr::List(items) => {
            let mut stars = 0;
            for item in items {
                if let Expr::Starred(inner) = item {
                    stars += 1;
                    if !allow_starred {
                        return Err("starred assignment target is not allowed here".into());
                    }
                    check_target(inner, false)?;
                } else {
                    check_target(item, true)?;
                }
            }
            if stars > 1 {
                return Err("multiple starred expressions in assignment".into());
            }
            Ok(())
        }
        _ => Err("cannot assign to expression".into()),
    }
}

pub fn parse_expression(source: &str) -> Result<Expr, String> {
    let wrapped = format!("({source}\n)");
    let tokens = tokenize(&wrapped).map_err(|(_, m)| m)?;
    let mut parser = Parser { tokens, pos: 0 };
    parser.expect_op("(").map_err(|(_, m)| m)?;
    let expr = parser.star_expressions().map_err(|(_, m)| m)?;
    parser.expect_op(")").map_err(|(_, m)| m)?;
    if !matches!(parser.tok(), Tok::Newline | Tok::Eof) {
        return Err("invalid f-string expression".into());
    }
    Ok(expr)
}

pub fn parse_fstring(body: &str, raw: bool, line: u32) -> Result<Vec<FPart>, String> {
    let chars: Vec<char> = body.chars().collect();
    let mut parts = Vec::new();
    let mut literal = String::new();
    let mut i = 0;
    let flush = |literal: &mut String, parts: &mut Vec<FPart>| -> Result<(), String> {
        if literal.is_empty() {
            return Ok(());
        }
        let text = if raw {
            std::mem::take(literal)
        } else {
            let value = unescape(literal, false, line)?;
            literal.clear();
            value
        };
        if !text.is_empty() {
            parts.push(FPart::Lit(Rc::from(text)));
        }
        Ok(())
    };
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && !raw && i + 1 < chars.len() {
            if chars[i + 1] == 'N' {
                return Err("named unicode escapes are unsupported".into());
            }
            literal.push(c);
            literal.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if c == '{' {
            if chars.get(i + 1) == Some(&'{') {
                literal.push('{');
                i += 2;
                continue;
            }
            flush(&mut literal, &mut parts)?;
            let (part, next) = parse_field(&chars, i + 1, raw, line)?;
            parts.push(part);
            i = next;
            continue;
        }
        if c == '}' {
            if chars.get(i + 1) == Some(&'}') {
                literal.push('}');
                i += 2;
                continue;
            }
            return Err("f-string: single '}' is not allowed".into());
        }
        literal.push(c);
        i += 1;
    }
    flush(&mut literal, &mut parts)?;
    Ok(parts)
}

fn parse_field(chars: &[char], start: usize, raw: bool, line: u32) -> Result<(FPart, usize), String> {
    let mut depth = 0usize;
    let mut i = start;
    let mut quote: Option<char> = None;
    // Find the end of the expression.
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = quote {
            if c == '\\' {
                i += 2;
                continue;
            }
            if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '(' | '[' | '{' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            '}' if depth > 0 => depth -= 1,
            '}' if depth == 0 => break,
            '!' if depth == 0 && chars.get(i + 1) != Some(&'=') => break,
            ':' if depth == 0 => break,
            '=' if depth == 0 => {
                let prev = if i > start { chars[i - 1] } else { ' ' };
                let next = chars.get(i + 1).copied().unwrap_or(' ');
                if next != '=' && !matches!(prev, '=' | '!' | '<' | '>' | ':') {
                    // Debug specifier: `=` followed by optional whitespace then a terminator.
                    let mut j = i + 1;
                    while chars.get(j).is_some_and(|c| c.is_whitespace()) {
                        j += 1;
                    }
                    if matches!(chars.get(j), Some('}' | '!' | ':')) {
                        break;
                    }
                }
                if next == '=' {
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    if i >= chars.len() {
        return Err("f-string: expecting '}'".into());
    }
    let expr_text: String = chars[start..i].iter().collect();
    if expr_text.trim().is_empty() {
        return Err("f-string: valid expression required".into());
    }
    let expr = parse_expression(&expr_text)?;
    let mut debug = None;
    if chars[i] == '=' {
        let mut j = i + 1;
        while chars.get(j).is_some_and(|c| c.is_whitespace()) {
            j += 1;
        }
        let text: String = chars[start..j].iter().collect();
        debug = Some(Rc::from(text));
        i = j;
    }
    let mut conversion = None;
    if chars[i] == '!' {
        let kind = *chars.get(i + 1).ok_or("f-string: missing conversion")?;
        if !matches!(kind, 's' | 'r' | 'a') {
            return Err("f-string: invalid conversion character".into());
        }
        conversion = Some(kind);
        i += 2;
    }
    let mut spec = None;
    if chars.get(i) == Some(&':') {
        // The spec runs to the matching '}' and may contain nested fields.
        let spec_start = i + 1;
        let mut j = spec_start;
        let mut nested = 0usize;
        while j < chars.len() {
            match chars[j] {
                '{' => nested += 1,
                '}' if nested > 0 => nested -= 1,
                '}' => break,
                _ => {}
            }
            j += 1;
        }
        let spec_text: String = chars[spec_start..j].iter().collect();
        spec = Some(parse_fstring(&spec_text, raw, line)?);
        i = j;
    }
    if chars.get(i) != Some(&'}') {
        return Err("f-string: expecting '}'".into());
    }
    if debug.is_some() && conversion.is_none() && spec.is_none() {
        conversion = Some('r');
    }
    Ok((
        FPart::Field {
            expr,
            conversion,
            spec,
            debug,
        },
        i + 1,
    ))
}
