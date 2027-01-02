//! A build-time snapshot of the library modules that still run from `CPython`'s source.
//!
//! Those modules are parsed once, when the snapshot is written, and restored from the binary
//! when the installed source is the same. Function bodies stay in the source and are still
//! parsed on the first call. A different installation falls back to reading and parsing as before.

use super::ast::{
    Arg, BinOp, Body, ClassDef, CmpOp, Comp, CompFor, CompKind, ExceptClause, Expr, FPart, FuncDef, Later, Module,
    Name, Param, Pattern, Stmt, StmtKind, UnaryOp,
};
use super::attrs::{AttrName, intern, label};
use super::shared::{Shared, Text};
use super::value::Value;
use sha2::{Digest, Sha256};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::OnceLock;

const MAGIC: &[u8; 8] = b"PRYLIB1\0";
const SNAPSHOT: &[u8] = include_bytes!("data/library.snap");

/// The parsed module `name`, if the snapshot has this exact source.
pub fn restore(name: &str, source: &str, first_line: u32) -> Option<Module> {
    let entry = find(name)?;
    if entry.hash != hash(source.as_bytes()) {
        return None;
    }
    let mut reader = Reader { data: entry.ast, pos: 0 };
    let mut module = reader.module().ok()?;
    if reader.pos != reader.data.len() {
        return None;
    }
    rebase_module(&mut module, first_line);
    let spans: Vec<(u32, u32)> =
        entry.spans.iter().map(|(first, last)| (first.saturating_add(first_line), last.saturating_add(first_line))).collect();
    super::parser::add_spans(&spans);
    Some(module)
}

struct Entry {
    hash: [u8; 32],
    spans: Vec<(u32, u32)>,
    ast: &'static [u8],
}

fn catalog() -> &'static [Named] {
    static CATALOG: OnceLock<Vec<Named>> = OnceLock::new();
    CATALOG.get_or_init(read_catalog)
}

struct Named {
    name: &'static str,
    entry: Entry,
}

fn find(name: &str) -> Option<&'static Entry> {
    catalog().iter().find(|item| item.name == name).map(|item| &item.entry)
}

fn read_catalog() -> Vec<Named> {
    let mut reader = Reader { data: SNAPSHOT, pos: 0 };
    let mut modules = Vec::new();
    if reader.take(MAGIC.len()) != Some(MAGIC.as_slice()) {
        return modules;
    }
    let Some(count) = reader.u32() else { return modules };
    for _ in 0..count {
        let Some(name) = reader.text() else { return modules };
        let Some(hash) = reader.array32() else { return modules };
        let Some(span_count) = reader.u32() else { return modules };
        let Some(capacity) = usize::try_from(span_count).ok() else { return modules };
        let mut spans = Vec::with_capacity(capacity);
        for _ in 0..span_count {
            let (Some(first), Some(last)) = (reader.u32(), reader.u32()) else { return modules };
            spans.push((first, last));
        }
        let Some(ast) = reader.bytes() else { return modules };
        modules.push(Named { name, entry: Entry { hash, spans, ast } });
    }
    modules
}

fn hash(source: &[u8]) -> [u8; 32] {
    Sha256::digest(source).into()
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(count)?;
        let bytes = self.data.get(self.pos..end)?;
        self.pos = end;
        Some(bytes)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }

    fn u32(&mut self) -> Option<u32> {
        let bytes: [u8; 4] = self.take(4)?.try_into().ok()?;
        Some(u32::from_le_bytes(bytes))
    }

    fn u64(&mut self) -> Option<u64> {
        let bytes: [u8; 8] = self.take(8)?.try_into().ok()?;
        Some(u64::from_le_bytes(bytes))
    }

    fn i64(&mut self) -> Option<i64> {
        let bytes: [u8; 8] = self.take(8)?.try_into().ok()?;
        Some(i64::from_le_bytes(bytes))
    }

    fn usize(&mut self) -> Option<usize> {
        usize::try_from(self.u32()?).ok()
    }

    fn bytes(&mut self) -> Option<&'a [u8]> {
        let len = self.usize()?;
        self.take(len)
    }

    fn text(&mut self) -> Option<&'a str> {
        std::str::from_utf8(self.bytes()?).ok()
    }

    fn array32(&mut self) -> Option<[u8; 32]> {
        self.take(32)?.try_into().ok()
    }

    fn flag(&mut self) -> Option<bool> {
        match self.u8()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    fn module(&mut self) -> Result<Module, ()> {
        Ok(Module { body: self.stmts()? })
    }

    fn stmts(&mut self) -> Result<Vec<Stmt>, ()> {
        let count = self.usize().ok_or(())?;
        let mut body = Vec::with_capacity(count);
        for _ in 0..count {
            body.push(self.stmt()?);
        }
        Ok(body)
    }

    fn stmt(&mut self) -> Result<Stmt, ()> {
        let line = self.u32().ok_or(())?;
        let spans = self.flag().ok_or(())?;
        let yields = self.flag().ok_or(())?;
        let kind = self.stmt_kind()?;
        Ok(Stmt { line, spans, yields, heat: Cell::new(0), kind })
    }

    fn stmt_kind(&mut self) -> Result<StmtKind, ()> {
        Ok(match self.u8().ok_or(())? {
            0 => StmtKind::Expr(self.expr()?),
            1 => {
                let count = self.usize().ok_or(())?;
                let mut targets = Vec::with_capacity(count);
                for _ in 0..count {
                    targets.push(self.expr()?);
                }
                StmtKind::Assign(targets, self.expr()?)
            }
            2 => StmtKind::AugAssign(self.expr()?, self.binop()?, self.expr()?),
            3 => StmtKind::AnnAssign(self.expr()?, self.opt_expr()?, self.flag().ok_or(())?),
            4 => StmtKind::If(self.expr()?, self.stmts()?, self.stmts()?),
            5 => StmtKind::While(self.expr()?, self.stmts()?, self.stmts()?),
            6 => StmtKind::For(self.expr()?, self.expr()?, self.stmts()?, self.stmts()?),
            7 => self.match_stmt()?,
            8 => StmtKind::Break,
            9 => StmtKind::Continue,
            10 => StmtKind::Pass,
            11 => StmtKind::Return(self.opt_expr()?),
            12 => StmtKind::Raise(self.opt_expr()?, self.opt_expr()?),
            13 => self.try_stmt()?,
            14 => {
                let count = self.usize().ok_or(())?;
                let mut items = Vec::with_capacity(count);
                for _ in 0..count {
                    items.push((self.expr()?, self.opt_expr()?));
                }
                StmtKind::With(items, self.stmts()?)
            }
            15 => {
                let count = self.usize().ok_or(())?;
                let mut targets = Vec::with_capacity(count);
                for _ in 0..count {
                    targets.push(self.expr()?);
                }
                StmtKind::Yield { targets, value: self.opt_expr()?, from: self.flag().ok_or(())? }
            }
            16 => {
                let name = self.name()?;
                let def = Rc::new(self.func()?);
                let count = self.usize().ok_or(())?;
                let mut decorators = Vec::with_capacity(count);
                for _ in 0..count {
                    decorators.push(self.expr()?);
                }
                StmtKind::Def(name, def, decorators)
            }
            17 => StmtKind::Class(self.name()?, Rc::new(self.class()?)),
            18 => {
                let count = self.usize().ok_or(())?;
                let mut names = Vec::with_capacity(count);
                for _ in 0..count {
                    names.push((intern(self.text().ok_or(())?), self.name()?, self.flag().ok_or(())?));
                }
                StmtKind::Import(names, self.flag().ok_or(())?)
            }
            19 => {
                let module = intern(self.text().ok_or(())?);
                let count = self.usize().ok_or(())?;
                let mut names = Vec::with_capacity(count);
                for _ in 0..count {
                    names.push((intern(self.text().ok_or(())?), self.name()?));
                }
                StmtKind::ImportFrom(module, names)
            }
            20 => StmtKind::Global(self.texts()?),
            21 => StmtKind::Nonlocal(self.texts()?),
            22 => {
                let count = self.usize().ok_or(())?;
                let mut targets = Vec::with_capacity(count);
                for _ in 0..count {
                    targets.push(self.expr()?);
                }
                StmtKind::Del(targets)
            }
            23 => StmtKind::Assert(self.expr()?, self.opt_expr()?),
            _ => return Err(()),
        })
    }

    fn match_stmt(&mut self) -> Result<StmtKind, ()> {
        let subject = self.expr()?;
        let count = self.usize().ok_or(())?;
        let mut cases = Vec::with_capacity(count);
        for _ in 0..count {
            cases.push(super::ast::Case {
                line: self.u32().ok_or(())?,
                spans: self.flag().ok_or(())?,
                pattern: self.pattern()?,
                guard: self.opt_expr()?,
                body: self.stmts()?,
            });
        }
        Ok(StmtKind::Match(subject, cases))
    }

    fn try_stmt(&mut self) -> Result<StmtKind, ()> {
        let body = self.stmts()?;
        let count = self.usize().ok_or(())?;
        let mut handlers = Vec::with_capacity(count);
        for _ in 0..count {
            handlers.push(ExceptClause {
                kind: self.opt_expr()?,
                name: self.opt_name()?,
                body: self.stmts()?,
            });
        }
        Ok(StmtKind::Try { body, handlers, orelse: self.stmts()?, finally: self.stmts()? })
    }

    fn expr(&mut self) -> Result<Expr, ()> {
        Ok(match self.u8().ok_or(())? {
            0 => Expr::Const(self.value()?),
            1 => Expr::Name(self.name()?),
            2 => Expr::Attr(Box::new(self.expr()?), Box::new(AttrName::new(intern(self.text().ok_or(())?)))),
            3 => Expr::Sub(Box::new(self.expr()?), Box::new(self.expr()?)),
            4 => Expr::Slice(self.opt_expr()?.map(Box::new), self.opt_expr()?.map(Box::new), self.opt_expr()?.map(Box::new)),
            5 => {
                let function = Box::new(self.expr()?);
                let count = self.usize().ok_or(())?;
                let mut args = Vec::with_capacity(count);
                for _ in 0..count {
                    args.push(self.arg()?);
                }
                Expr::Call(function, args, self.u32().ok_or(())?)
            }
            6 => Expr::Bin(self.binop()?, Box::new(self.expr()?), Box::new(self.expr()?)),
            7 => Expr::Unary(self.unary()?, Box::new(self.expr()?)),
            8 => Expr::And(Box::new(self.expr()?), Box::new(self.expr()?)),
            9 => Expr::Or(Box::new(self.expr()?), Box::new(self.expr()?)),
            10 => {
                let first = Box::new(self.expr()?);
                let count = self.usize().ok_or(())?;
                let mut rest = Vec::with_capacity(count);
                for _ in 0..count {
                    rest.push((self.cmp()?, self.expr()?));
                }
                Expr::Compare(first, rest)
            }
            11 => Expr::IfExp(Box::new(self.expr()?), Box::new(self.expr()?), Box::new(self.expr()?)),
            12 => Expr::Lambda(Rc::new(self.func()?)),
            13 => Expr::Tuple(self.exprs()?),
            14 => Expr::List(self.exprs()?),
            15 => Expr::Set(self.exprs()?),
            16 => {
                let count = self.usize().ok_or(())?;
                let mut items = Vec::with_capacity(count);
                for _ in 0..count {
                    items.push((self.opt_expr()?, self.expr()?));
                }
                Expr::Dict(items)
            }
            17 => Expr::Starred(Box::new(self.expr()?)),
            18 => Expr::Comp(Rc::new(self.comp()?)),
            19 => Expr::FStr(self.fparts()?),
            20 => Expr::Walrus(self.name()?, Box::new(self.expr()?)),
            _ => return Err(()),
        })
    }

    fn exprs(&mut self) -> Result<Vec<Expr>, ()> {
        let count = self.usize().ok_or(())?;
        let mut items = Vec::with_capacity(count);
        for _ in 0..count {
            items.push(self.expr()?);
        }
        Ok(items)
    }

    fn opt_expr(&mut self) -> Result<Option<Expr>, ()> {
        if self.flag().ok_or(())? { Ok(Some(self.expr()?)) } else { Ok(None) }
    }

    fn name(&mut self) -> Result<Name, ()> {
        Ok(Name::new(intern(self.text().ok_or(())?)))
    }

    fn opt_name(&mut self) -> Result<Option<Name>, ()> {
        if self.flag().ok_or(())? { Ok(Some(self.name()?)) } else { Ok(None) }
    }

    fn texts(&mut self) -> Result<Vec<Text>, ()> {
        let count = self.usize().ok_or(())?;
        let mut names = Vec::with_capacity(count);
        for _ in 0..count {
            names.push(intern(self.text().ok_or(())?));
        }
        Ok(names)
    }

    fn arg(&mut self) -> Result<Arg, ()> {
        Ok(match self.u8().ok_or(())? {
            0 => Arg::Pos(self.expr()?),
            1 => Arg::Star(self.expr()?),
            2 => Arg::Kw(intern(self.text().ok_or(())?), self.expr()?),
            3 => Arg::StarStar(self.expr()?),
            _ => return Err(()),
        })
    }

    fn func(&mut self) -> Result<FuncDef, ()> {
        let name = intern(self.text().ok_or(())?);
        let count = self.usize().ok_or(())?;
        let mut params = Vec::with_capacity(count);
        for _ in 0..count {
            params.push(Param { name: self.name()?, default: self.opt_expr()? });
        }
        Ok(FuncDef {
            label: label(&name),
            name,
            params,
            vararg: self.opt_name()?,
            positional: self.usize().ok_or(())?,
            unnamed: self.usize().ok_or(())?,
            kwarg: self.opt_name()?,
            body: self.body()?,
            generator: self.flag().ok_or(())?,
            notices: self.flag().ok_or(())?,
            returns_item: self.flag().ok_or(())?,
            scope: super::ast::ScopeInfo::default(),
            native_calls: Cell::new(0),
        })
    }

    fn body(&mut self) -> Result<Body, ()> {
        Ok(match self.u8().ok_or(())? {
            0 => Body::from(self.stmts()?),
            1 => Body::from(Later {
                range: self.usize().ok_or(())?..self.usize().ok_or(())?,
                line: self.u32().ok_or(())?,
            }),
            _ => return Err(()),
        })
    }

    fn class(&mut self) -> Result<ClassDef, ()> {
        let name = intern(self.text().ok_or(())?);
        let bases = self.exprs()?;
        let count = self.usize().ok_or(())?;
        let mut keywords = Vec::with_capacity(count);
        for _ in 0..count {
            keywords.push((intern(self.text().ok_or(())?), self.expr()?));
        }
        let body = self.stmts()?;
        let decorators = self.exprs()?;
        let count = self.usize().ok_or(())?;
        let mut fields = Vec::with_capacity(count);
        for _ in 0..count {
            fields.push((intern(self.text().ok_or(())?), self.flag().ok_or(())?));
        }
        Ok(ClassDef {
            name,
            bases,
            keywords,
            body,
            scope: super::ast::ScopeInfo::default(),
            decorators,
            slot_names: RefCell::new(Vec::new()),
            fields,
            nested: Cell::new(self.flag().ok_or(())?),
        })
    }

    fn comp(&mut self) -> Result<Comp, ()> {
        let kind = match self.u8().ok_or(())? {
            0 => CompKind::List,
            1 => CompKind::Set,
            2 => CompKind::Dict,
            3 => CompKind::Gen,
            _ => return Err(()),
        };
        let elt = self.expr()?;
        let value = self.opt_expr()?;
        let count = self.usize().ok_or(())?;
        let mut fors = Vec::with_capacity(count);
        for _ in 0..count {
            fors.push(CompFor { target: self.expr()?, iter: self.expr()?, ifs: self.exprs()? });
        }
        Ok(Comp {
            kind,
            elt,
            value,
            fors,
            scope: super::ast::ScopeInfo::default(),
            lines: (self.u32().ok_or(())?, self.u32().ok_or(())?),
            native_items: Cell::new(u32::MAX),
        })
    }

    fn pattern(&mut self) -> Result<Pattern, ()> {
        Ok(match self.u8().ok_or(())? {
            0 => Pattern::Any,
            1 => Pattern::Bind(if self.flag().ok_or(())? { Some(Box::new(self.pattern()?)) } else { None }, self.name()?),
            2 => Pattern::Value(self.expr()?),
            3 => Pattern::Is(self.value()?),
            4 => {
                let count = self.usize().ok_or(())?;
                let mut parts = Vec::with_capacity(count);
                for _ in 0..count {
                    parts.push(self.pattern()?);
                }
                Pattern::Or(parts)
            }
            5 => {
                let count = self.usize().ok_or(())?;
                let mut parts = Vec::with_capacity(count);
                for _ in 0..count {
                    parts.push(self.pattern()?);
                }
                Pattern::Sequence(parts)
            }
            6 => Pattern::Star(self.opt_name()?),
            7 => {
                let count = self.usize().ok_or(())?;
                let mut items = Vec::with_capacity(count);
                for _ in 0..count {
                    items.push((self.expr()?, self.pattern()?));
                }
                Pattern::Mapping(items, self.opt_name()?)
            }
            8 => {
                let class = self.expr()?;
                let positional = {
                    let count = self.usize().ok_or(())?;
                    let mut parts = Vec::with_capacity(count);
                    for _ in 0..count {
                        parts.push(self.pattern()?);
                    }
                    parts
                };
                let count = self.usize().ok_or(())?;
                let mut keywords = Vec::with_capacity(count);
                for _ in 0..count {
                    keywords.push((intern(self.text().ok_or(())?), self.pattern()?));
                }
                Pattern::Class(class, positional, keywords)
            }
            _ => return Err(()),
        })
    }

    fn fparts(&mut self) -> Result<Vec<FPart>, ()> {
        let count = self.usize().ok_or(())?;
        let mut parts = Vec::with_capacity(count);
        for _ in 0..count {
            parts.push(self.fpart()?);
        }
        Ok(parts)
    }

    fn fpart(&mut self) -> Result<FPart, ()> {
        Ok(match self.u8().ok_or(())? {
            0 => FPart::Lit(intern(self.text().ok_or(())?)),
            1 => FPart::Field {
                expr: self.expr()?,
                conversion: match self.u8().ok_or(())? {
                    0 => None,
                    letter => Some(char::from(letter)),
                },
                spec: if self.flag().ok_or(())? { Some(self.fparts()?) } else { None },
                debug: if self.flag().ok_or(())? { Some(intern(self.text().ok_or(())?)) } else { None },
            },
            _ => return Err(()),
        })
    }

    fn value(&mut self) -> Result<Value, ()> {
        Ok(match self.u8().ok_or(())? {
            0 => Value::None,
            1 => Value::Ellipsis,
            2 => Value::Bool(self.flag().ok_or(())?),
            3 => Value::Int(self.i64().ok_or(())?),
            4 => Value::Float(f64::from_bits(self.u64().ok_or(())?)),
            5 => Value::Str(intern(self.text().ok_or(())?)),
            6 => Value::Bytes(Shared::from(self.bytes().ok_or(())?)),
            7 => {
                let bytes = self.bytes().ok_or(())?;
                Value::BigInt(Rc::new(num_bigint::BigInt::from_signed_bytes_le(bytes)))
            }
            _ => return Err(()),
        })
    }

    fn binop(&mut self) -> Result<BinOp, ()> {
        Ok(match self.u8().ok_or(())? {
            0 => BinOp::Add,
            1 => BinOp::Sub,
            2 => BinOp::Mul,
            3 => BinOp::Div,
            4 => BinOp::FloorDiv,
            5 => BinOp::Mod,
            6 => BinOp::Pow,
            7 => BinOp::LShift,
            8 => BinOp::RShift,
            9 => BinOp::BitAnd,
            10 => BinOp::BitOr,
            11 => BinOp::BitXor,
            12 => BinOp::MatMul,
            _ => return Err(()),
        })
    }

    fn cmp(&mut self) -> Result<CmpOp, ()> {
        Ok(match self.u8().ok_or(())? {
            0 => CmpOp::Eq,
            1 => CmpOp::Ne,
            2 => CmpOp::Lt,
            3 => CmpOp::Le,
            4 => CmpOp::Gt,
            5 => CmpOp::Ge,
            6 => CmpOp::In,
            7 => CmpOp::NotIn,
            8 => CmpOp::Is,
            9 => CmpOp::IsNot,
            _ => return Err(()),
        })
    }

    fn unary(&mut self) -> Result<UnaryOp, ()> {
        Ok(match self.u8().ok_or(())? {
            0 => UnaryOp::Neg,
            1 => UnaryOp::Pos,
            2 => UnaryOp::Invert,
            3 => UnaryOp::Not,
            _ => return Err(()),
        })
    }
}

fn rebase_module(module: &mut Module, add: u32) {
    rebase_stmts(&mut module.body, add);
}

fn rebase_stmts(body: &mut [Stmt], add: u32) {
    for stmt in body {
        stmt.line = stmt.line.saturating_add(add);
        rebase_kind(&mut stmt.kind, add);
    }
}

fn rebase_kind(kind: &mut StmtKind, add: u32) {
    match kind {
        StmtKind::Expr(expr) | StmtKind::AugAssign(expr, _, _) | StmtKind::Return(Some(expr)) | StmtKind::Assert(expr, _) => {
            rebase_expr(expr, add);
            if let StmtKind::AugAssign(_, _, value) | StmtKind::Assert(_, Some(value)) = kind {
                rebase_expr(value, add);
            }
        }
        StmtKind::Assign(targets, value) => {
            for target in targets {
                rebase_expr(target, add);
            }
            rebase_expr(value, add);
        }
        StmtKind::AnnAssign(target, value, _) => {
            rebase_expr(target, add);
            if let Some(value) = value {
                rebase_expr(value, add);
            }
        }
        StmtKind::If(test, body, orelse) | StmtKind::While(test, body, orelse) => {
            rebase_expr(test, add);
            rebase_stmts(body, add);
            rebase_stmts(orelse, add);
        }
        StmtKind::For(target, iter, body, orelse) => {
            rebase_expr(target, add);
            rebase_expr(iter, add);
            rebase_stmts(body, add);
            rebase_stmts(orelse, add);
        }
        StmtKind::Match(subject, cases) => {
            rebase_expr(subject, add);
            for case in cases {
                case.line = case.line.saturating_add(add);
                rebase_pattern(&mut case.pattern, add);
                if let Some(guard) = &mut case.guard {
                    rebase_expr(guard, add);
                }
                rebase_stmts(&mut case.body, add);
            }
        }
        StmtKind::Raise(kind, cause) => {
            if let Some(kind) = kind {
                rebase_expr(kind, add);
            }
            if let Some(cause) = cause {
                rebase_expr(cause, add);
            }
        }
        StmtKind::Try { body, handlers, orelse, finally } => {
            rebase_stmts(body, add);
            for handler in handlers {
                if let Some(kind) = &mut handler.kind {
                    rebase_expr(kind, add);
                }
                rebase_stmts(&mut handler.body, add);
            }
            rebase_stmts(orelse, add);
            rebase_stmts(finally, add);
        }
        StmtKind::With(items, body) => {
            for (expr, target) in items {
                rebase_expr(expr, add);
                if let Some(target) = target {
                    rebase_expr(target, add);
                }
            }
            rebase_stmts(body, add);
        }
        StmtKind::Yield { targets, value, .. } => {
            for target in targets {
                rebase_expr(target, add);
            }
            if let Some(value) = value {
                rebase_expr(value, add);
            }
        }
        StmtKind::Def(_, def, decorators) => {
            rebase_func(def, add);
            for decorator in decorators {
                rebase_expr(decorator, add);
            }
        }
        StmtKind::Class(_, class) => rebase_class(class, add),
        StmtKind::Del(targets) => {
            for target in targets {
                rebase_expr(target, add);
            }
        }
        StmtKind::Return(None)
        | StmtKind::Break
        | StmtKind::Continue
        | StmtKind::Pass
        | StmtKind::Import(..)
        | StmtKind::ImportFrom(..)
        | StmtKind::Global(_)
        | StmtKind::Nonlocal(_) => {}
    }
}

fn rebase_expr(expr: &mut Expr, add: u32) {
    match expr {
        Expr::Const(_) | Expr::Name(_) => {}
        Expr::Attr(object, _) | Expr::Unary(_, object) | Expr::Starred(object) => rebase_expr(object, add),
        Expr::Sub(object, index) | Expr::Bin(_, object, index) | Expr::And(object, index) | Expr::Or(object, index) => {
            rebase_expr(object, add);
            rebase_expr(index, add);
        }
        Expr::Slice(lower, upper, stride) => {
            for item in [lower, upper, stride].into_iter().flatten() {
                rebase_expr(item, add);
            }
        }
        Expr::Call(function, args, line) => {
            rebase_expr(function, add);
            for arg in args {
                match arg {
                    Arg::Pos(expr) | Arg::Star(expr) | Arg::Kw(_, expr) | Arg::StarStar(expr) => rebase_expr(expr, add),
                }
            }
            if *line != 0 {
                *line = line.saturating_add(add);
            }
        }
        Expr::Compare(first, rest) => {
            rebase_expr(first, add);
            for (_, expr) in rest {
                rebase_expr(expr, add);
            }
        }
        Expr::IfExp(test, then, other) => {
            rebase_expr(test, add);
            rebase_expr(then, add);
            rebase_expr(other, add);
        }
        Expr::Lambda(def) => rebase_func(def, add),
        Expr::Tuple(items) | Expr::List(items) | Expr::Set(items) => {
            for item in items {
                rebase_expr(item, add);
            }
        }
        Expr::Dict(items) => {
            for (key, value) in items {
                if let Some(key) = key {
                    rebase_expr(key, add);
                }
                rebase_expr(value, add);
            }
        }
        Expr::Comp(comp) => rebase_comp(comp, add),
        Expr::FStr(parts) => rebase_fparts(parts, add),
        Expr::Walrus(_, value) => rebase_expr(value, add),
    }
}

fn rebase_comp(comp: &mut Rc<Comp>, add: u32) {
    // The snapshot restores a fresh tree, so this is the only owner.
    if let Some(comp) = Rc::get_mut(comp) {
        rebase_expr(&mut comp.elt, add);
        if let Some(value) = &mut comp.value {
            rebase_expr(value, add);
        }
        for clause in &mut comp.fors {
            rebase_expr(&mut clause.target, add);
            rebase_expr(&mut clause.iter, add);
            for test in &mut clause.ifs {
                rebase_expr(test, add);
            }
        }
        comp.lines.0 = comp.lines.0.saturating_add(add);
        comp.lines.1 = comp.lines.1.saturating_add(add);
    }
}

fn rebase_func(def: &mut Rc<FuncDef>, add: u32) {
    if let Some(def) = Rc::get_mut(def) {
        for param in &mut def.params {
            if let Some(default) = &mut param.default {
                rebase_expr(default, add);
            }
        }
        if let Some(later) = def.body.later() {
            let later = Later { range: later.range.clone(), line: later.line.saturating_add(add) };
            def.body = Body::from(later);
        } else if let Some(body) = def.body.parsed_mut() {
            rebase_stmts(body, add);
        }
    }
}

fn rebase_class(class: &mut Rc<ClassDef>, add: u32) {
    if let Some(class) = Rc::get_mut(class) {
        for base in &mut class.bases {
            rebase_expr(base, add);
        }
        for (_, value) in &mut class.keywords {
            rebase_expr(value, add);
        }
        rebase_stmts(&mut class.body, add);
        for decorator in &mut class.decorators {
            rebase_expr(decorator, add);
        }
    }
}

fn rebase_pattern(pattern: &mut Pattern, add: u32) {
    match pattern {
        Pattern::Any | Pattern::Star(_) | Pattern::Is(_) => {}
        Pattern::Bind(inner, _) => {
            if let Some(inner) = inner {
                rebase_pattern(inner, add);
            }
        }
        Pattern::Value(expr) | Pattern::Class(expr, _, _) => {
            rebase_expr(expr, add);
            if let Pattern::Class(_, positional, keywords) = pattern {
                for item in positional {
                    rebase_pattern(item, add);
                }
                for (_, item) in keywords {
                    rebase_pattern(item, add);
                }
            }
        }
        Pattern::Or(parts) | Pattern::Sequence(parts) => {
            for item in parts {
                rebase_pattern(item, add);
            }
        }
        Pattern::Mapping(items, _) => {
            for (key, item) in items {
                rebase_expr(key, add);
                rebase_pattern(item, add);
            }
        }
    }
}

fn rebase_fparts(parts: &mut [FPart], add: u32) {
    for part in parts {
        if let FPart::Field { expr, spec, .. } = part {
            rebase_expr(expr, add);
            if let Some(spec) = spec {
                rebase_fparts(spec, add);
            }
        }
    }
}

/// Writes the snapshot of the library that `python3` on this machine has, if it can be parsed.
#[cfg(test)]
pub fn write_snapshot(path: &std::path::Path) -> Result<usize, String> {
    let library = stdlib_directory()?;
    let mut modules = Vec::new();
    for name in super::imports::LIBRARY.iter().copied().chain([super::imports::MIXINS]) {
        if name.starts_with("PIL.") {
            continue;
        }
        let file = library_file(&library, name);
        let Ok(source) = std::fs::read_to_string(&file) else { continue };
        let source = super::imports::needed(name, source);
        if let Some(entry) = freeze_module(name, &source) {
            modules.push(entry);
        }
    }
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    put_u32(&mut out, u32::try_from(modules.len()).map_err(|_| "too many modules")?);
    for (name, hash, _source, spans, ast) in &modules {
        put_bytes(&mut out, name.as_bytes());
        out.extend_from_slice(hash);
        put_u32(&mut out, u32::try_from(spans.len()).map_err(|_| "too many spans")?);
        for (first, last) in spans {
            put_u32(&mut out, *first);
            put_u32(&mut out, *last);
        }
        put_bytes(&mut out, ast);
    }
    std::fs::write(path, out).map_err(|error| error.to_string())?;
    Ok(modules.len())
}

#[cfg(test)]
fn stdlib_directory() -> Result<std::path::PathBuf, String> {
    let output = std::process::Command::new("python3")
        .args(["-c", "import sysconfig; print(sysconfig.get_path('stdlib'))"])
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err("python3 has no library directory".into());
    }
    let path = String::from_utf8(output.stdout).map_err(|error| error.to_string())?;
    Ok(std::path::PathBuf::from(path.trim()))
}

#[cfg(test)]
fn library_file(library: &std::path::Path, name: &str) -> std::path::PathBuf {
    if name == super::imports::MIXINS {
        library.join("_collections_abc.py")
    } else {
        library.join(format!("{}.py", name.replace('.', "/")))
    }
}

#[cfg(test)]
type Frozen = (String, [u8; 32], Vec<u8>, Vec<(u32, u32)>, Vec<u8>);

#[cfg(test)]
fn freeze_module(name: &str, source: &str) -> Option<Frozen> {
    super::lexer::take_warnings();
    let start = super::parser::span_count();
    let package = name.rsplit_once('.').map_or("", |(top, _)| top);
    let parsed = super::parser::parse_module_at(source, 1, true, package);
    let warnings = super::lexer::take_warnings();
    let module = match parsed {
        Ok(module) if warnings.is_empty() => module,
        _ => return None,
    };
    let mut ast = Vec::new();
    if put_module(&mut ast, &module).is_err() {
        return None;
    }
    Some((name.to_string(), hash(source.as_bytes()), source.as_bytes().to_vec(), super::parser::spans_since(start), ast))
}

#[cfg(test)]
fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    put_u32(out, u32::try_from(bytes.len()).unwrap_or(u32::MAX));
    out.extend_from_slice(bytes);
}

#[cfg(test)]
fn put_flag(out: &mut Vec<u8>, value: bool) {
    out.push(u8::from(value));
}

#[cfg(test)]
fn put_module(out: &mut Vec<u8>, module: &Module) -> Result<(), ()> {
    put_stmts(out, &module.body)
}

#[cfg(test)]
fn put_stmts(out: &mut Vec<u8>, body: &[Stmt]) -> Result<(), ()> {
    put_u32(out, u32::try_from(body.len()).map_err(|_| ())?);
    for stmt in body {
        put_stmt(out, stmt)?;
    }
    Ok(())
}

#[cfg(test)]
fn put_stmt(out: &mut Vec<u8>, stmt: &Stmt) -> Result<(), ()> {
    put_u32(out, stmt.line);
    put_flag(out, stmt.spans);
    put_flag(out, stmt.yields);
    put_kind(out, &stmt.kind)
}

#[cfg(test)]
fn put_kind(out: &mut Vec<u8>, kind: &StmtKind) -> Result<(), ()> {
    match kind {
        StmtKind::Expr(expr) => {
            out.push(0);
            put_expr(out, expr)
        }
        StmtKind::Assign(targets, value) => {
            out.push(1);
            put_u32(out, u32::try_from(targets.len()).map_err(|_| ())?);
            for target in targets {
                put_expr(out, target)?;
            }
            put_expr(out, value)
        }
        StmtKind::AugAssign(target, op, value) => {
            out.push(2);
            put_expr(out, target)?;
            put_binop(out, *op);
            put_expr(out, value)
        }
        StmtKind::AnnAssign(target, value, flag) => {
            out.push(3);
            put_expr(out, target)?;
            put_opt_expr(out, value.as_ref())?;
            put_flag(out, *flag);
            Ok(())
        }
        StmtKind::If(test, body, orelse) => {
            out.push(4);
            put_expr(out, test)?;
            put_stmts(out, body)?;
            put_stmts(out, orelse)
        }
        StmtKind::While(test, body, orelse) => {
            out.push(5);
            put_expr(out, test)?;
            put_stmts(out, body)?;
            put_stmts(out, orelse)
        }
        StmtKind::For(target, iter, body, orelse) => {
            out.push(6);
            put_expr(out, target)?;
            put_expr(out, iter)?;
            put_stmts(out, body)?;
            put_stmts(out, orelse)
        }
        other => put_kind_rest(out, other),
    }
}

#[cfg(test)]
fn put_kind_rest(out: &mut Vec<u8>, kind: &StmtKind) -> Result<(), ()> {
    match kind {
        StmtKind::Match(subject, cases) => {
            out.push(7);
            put_expr(out, subject)?;
            put_u32(out, u32::try_from(cases.len()).map_err(|_| ())?);
            for case in cases {
                put_u32(out, case.line);
                put_flag(out, case.spans);
                put_pattern(out, &case.pattern)?;
                put_opt_expr(out, case.guard.as_ref())?;
                put_stmts(out, &case.body)?;
            }
            Ok(())
        }
        StmtKind::Break => {
            out.push(8);
            Ok(())
        }
        StmtKind::Continue => {
            out.push(9);
            Ok(())
        }
        StmtKind::Pass => {
            out.push(10);
            Ok(())
        }
        StmtKind::Return(value) => {
            out.push(11);
            put_opt_expr(out, value.as_ref())
        }
        StmtKind::Raise(kind, cause) => {
            out.push(12);
            put_opt_expr(out, kind.as_ref())?;
            put_opt_expr(out, cause.as_ref())
        }
        other => put_kind_tail(out, other),
    }
}

#[cfg(test)]
fn put_kind_tail(out: &mut Vec<u8>, kind: &StmtKind) -> Result<(), ()> {
    match kind {
        StmtKind::Try { body, handlers, orelse, finally } => {
            out.push(13);
            put_stmts(out, body)?;
            put_u32(out, u32::try_from(handlers.len()).map_err(|_| ())?);
            for handler in handlers {
                put_opt_expr(out, handler.kind.as_ref())?;
                put_opt_name(out, handler.name.as_ref());
                put_stmts(out, &handler.body)?;
            }
            put_stmts(out, orelse)?;
            put_stmts(out, finally)
        }
        StmtKind::With(items, body) => {
            out.push(14);
            put_u32(out, u32::try_from(items.len()).map_err(|_| ())?);
            for (expr, target) in items {
                put_expr(out, expr)?;
                put_opt_expr(out, target.as_ref())?;
            }
            put_stmts(out, body)
        }
        StmtKind::Yield { targets, value, from } => {
            out.push(15);
            put_u32(out, u32::try_from(targets.len()).map_err(|_| ())?);
            for target in targets {
                put_expr(out, target)?;
            }
            put_opt_expr(out, value.as_ref())?;
            put_flag(out, *from);
            Ok(())
        }
        StmtKind::Def(name, def, decorators) => {
            out.push(16);
            put_name(out, name);
            put_func(out, def)?;
            put_u32(out, u32::try_from(decorators.len()).map_err(|_| ())?);
            for decorator in decorators {
                put_expr(out, decorator)?;
            }
            Ok(())
        }
        StmtKind::Class(name, class) => {
            out.push(17);
            put_name(out, name);
            put_class(out, class)
        }
        StmtKind::Import(names, lazy) => {
            out.push(18);
            put_u32(out, u32::try_from(names.len()).map_err(|_| ())?);
            for (module, bound, whole) in names {
                put_bytes(out, module.as_bytes());
                put_name(out, bound);
                put_flag(out, *whole);
            }
            put_flag(out, *lazy);
            Ok(())
        }
        StmtKind::ImportFrom(module, names) => {
            out.push(19);
            put_bytes(out, module.as_bytes());
            put_u32(out, u32::try_from(names.len()).map_err(|_| ())?);
            for (attr, bound) in names {
                put_bytes(out, attr.as_bytes());
                put_name(out, bound);
            }
            Ok(())
        }
        StmtKind::Global(names) | StmtKind::Nonlocal(names) => {
            out.push(if matches!(kind, StmtKind::Global(_)) { 20 } else { 21 });
            put_texts(out, names);
            Ok(())
        }
        StmtKind::Del(targets) => {
            out.push(22);
            put_u32(out, u32::try_from(targets.len()).map_err(|_| ())?);
            for target in targets {
                put_expr(out, target)?;
            }
            Ok(())
        }
        StmtKind::Assert(test, message) => {
            out.push(23);
            put_expr(out, test)?;
            put_opt_expr(out, message.as_ref())
        }
        StmtKind::Expr(_)
        | StmtKind::Assign(..)
        | StmtKind::AugAssign(..)
        | StmtKind::AnnAssign(..)
        | StmtKind::If(..)
        | StmtKind::While(..)
        | StmtKind::For(..)
        | StmtKind::Match(..)
        | StmtKind::Break
        | StmtKind::Continue
        | StmtKind::Pass
        | StmtKind::Return(_)
        | StmtKind::Raise(..) => Err(()),
    }
}

#[cfg(test)]
fn put_expr(out: &mut Vec<u8>, expr: &Expr) -> Result<(), ()> {
    match expr {
        Expr::Const(value) => {
            out.push(0);
            put_value(out, value)
        }
        Expr::Name(name) => {
            out.push(1);
            put_name(out, name);
            Ok(())
        }
        Expr::Attr(object, name) => {
            out.push(2);
            put_expr(out, object)?;
            put_bytes(out, name.id.as_bytes());
            Ok(())
        }
        Expr::Sub(object, index) => {
            out.push(3);
            put_expr(out, object)?;
            put_expr(out, index)
        }
        Expr::Slice(lower, upper, stride) => {
            out.push(4);
            put_opt_expr(out, lower.as_deref())?;
            put_opt_expr(out, upper.as_deref())?;
            put_opt_expr(out, stride.as_deref())
        }
        Expr::Call(function, args, line) => {
            out.push(5);
            put_expr(out, function)?;
            put_u32(out, u32::try_from(args.len()).map_err(|_| ())?);
            for arg in args {
                put_arg(out, arg)?;
            }
            put_u32(out, *line);
            Ok(())
        }
        Expr::Bin(op, left, right) => {
            out.push(6);
            put_binop(out, *op);
            put_expr(out, left)?;
            put_expr(out, right)
        }
        Expr::Unary(op, value) => {
            out.push(7);
            put_unary(out, *op);
            put_expr(out, value)
        }
        Expr::And(left, right) => {
            out.push(8);
            put_expr(out, left)?;
            put_expr(out, right)
        }
        Expr::Or(left, right) => {
            out.push(9);
            put_expr(out, left)?;
            put_expr(out, right)
        }
        Expr::Compare(first, rest) => {
            out.push(10);
            put_expr(out, first)?;
            put_u32(out, u32::try_from(rest.len()).map_err(|_| ())?);
            for (op, value) in rest {
                put_cmp(out, *op);
                put_expr(out, value)?;
            }
            Ok(())
        }
        other => put_expr_rest(out, other),
    }
}

#[cfg(test)]
fn put_expr_rest(out: &mut Vec<u8>, expr: &Expr) -> Result<(), ()> {
    match expr {
        Expr::IfExp(test, then, other) => {
            out.push(11);
            put_expr(out, test)?;
            put_expr(out, then)?;
            put_expr(out, other)
        }
        Expr::Lambda(def) => {
            out.push(12);
            put_func(out, def)
        }
        Expr::Tuple(items) => {
            out.push(13);
            put_exprs(out, items)
        }
        Expr::List(items) => {
            out.push(14);
            put_exprs(out, items)
        }
        Expr::Set(items) => {
            out.push(15);
            put_exprs(out, items)
        }
        Expr::Dict(items) => {
            out.push(16);
            put_u32(out, u32::try_from(items.len()).map_err(|_| ())?);
            for (key, value) in items {
                put_opt_expr(out, key.as_ref())?;
                put_expr(out, value)?;
            }
            Ok(())
        }
        Expr::Starred(value) => {
            out.push(17);
            put_expr(out, value)
        }
        Expr::Comp(comp) => {
            out.push(18);
            put_comp(out, comp)
        }
        Expr::FStr(parts) => {
            out.push(19);
            put_fparts(out, parts)
        }
        Expr::Walrus(name, value) => {
            out.push(20);
            put_name(out, name);
            put_expr(out, value)
        }
        Expr::Const(_)
        | Expr::Name(_)
        | Expr::Attr(..)
        | Expr::Sub(..)
        | Expr::Slice(..)
        | Expr::Call(..)
        | Expr::Bin(..)
        | Expr::Unary(..)
        | Expr::And(..)
        | Expr::Or(..)
        | Expr::Compare(..) => Err(()),
    }
}

#[cfg(test)]
fn put_exprs(out: &mut Vec<u8>, items: &[Expr]) -> Result<(), ()> {
    put_u32(out, u32::try_from(items.len()).map_err(|_| ())?);
    for item in items {
        put_expr(out, item)?;
    }
    Ok(())
}

#[cfg(test)]
fn put_opt_expr(out: &mut Vec<u8>, expr: Option<&Expr>) -> Result<(), ()> {
    put_flag(out, expr.is_some());
    expr.map_or(Ok(()), |expr| put_expr(out, expr))
}

#[cfg(test)]
fn put_name(out: &mut Vec<u8>, name: &Name) {
    put_bytes(out, name.id.as_bytes());
}

#[cfg(test)]
fn put_opt_name(out: &mut Vec<u8>, name: Option<&Name>) {
    put_flag(out, name.is_some());
    if let Some(name) = name {
        put_name(out, name);
    }
}

#[cfg(test)]
fn put_texts(out: &mut Vec<u8>, names: &[Text]) {
    put_u32(out, u32::try_from(names.len()).unwrap_or(u32::MAX));
    for name in names {
        put_bytes(out, name.as_bytes());
    }
}

#[cfg(test)]
fn put_arg(out: &mut Vec<u8>, arg: &Arg) -> Result<(), ()> {
    match arg {
        Arg::Pos(expr) => {
            out.push(0);
            put_expr(out, expr)
        }
        Arg::Star(expr) => {
            out.push(1);
            put_expr(out, expr)
        }
        Arg::Kw(name, expr) => {
            out.push(2);
            put_bytes(out, name.as_bytes());
            put_expr(out, expr)
        }
        Arg::StarStar(expr) => {
            out.push(3);
            put_expr(out, expr)
        }
    }
}

#[cfg(test)]
fn put_func(out: &mut Vec<u8>, def: &FuncDef) -> Result<(), ()> {
    put_bytes(out, def.name.as_bytes());
    put_u32(out, u32::try_from(def.params.len()).map_err(|_| ())?);
    for param in &def.params {
        put_name(out, &param.name);
        put_opt_expr(out, param.default.as_ref())?;
    }
    put_opt_name(out, def.vararg.as_ref());
    put_u32(out, u32::try_from(def.positional).map_err(|_| ())?);
    put_u32(out, u32::try_from(def.unnamed).map_err(|_| ())?);
    put_opt_name(out, def.kwarg.as_ref());
    put_body(out, &def.body)?;
    put_flag(out, def.generator);
    put_flag(out, def.notices);
    put_flag(out, def.returns_item);
    Ok(())
}

#[cfg(test)]
fn put_body(out: &mut Vec<u8>, body: &Body) -> Result<(), ()> {
    if let Some(later) = body.later() {
        out.push(1);
        put_u32(out, u32::try_from(later.range.start).map_err(|_| ())?);
        put_u32(out, u32::try_from(later.range.end).map_err(|_| ())?);
        put_u32(out, later.line);
        Ok(())
    } else {
        out.push(0);
        put_stmts(out, body)
    }
}

#[cfg(test)]
fn put_class(out: &mut Vec<u8>, class: &ClassDef) -> Result<(), ()> {
    put_bytes(out, class.name.as_bytes());
    put_exprs(out, &class.bases)?;
    put_u32(out, u32::try_from(class.keywords.len()).map_err(|_| ())?);
    for (name, value) in &class.keywords {
        put_bytes(out, name.as_bytes());
        put_expr(out, value)?;
    }
    put_stmts(out, &class.body)?;
    put_exprs(out, &class.decorators)?;
    put_u32(out, u32::try_from(class.fields.len()).map_err(|_| ())?);
    for (name, flag) in &class.fields {
        put_bytes(out, name.as_bytes());
        put_flag(out, *flag);
    }
    put_flag(out, class.nested.get());
    Ok(())
}

#[cfg(test)]
fn put_comp(out: &mut Vec<u8>, comp: &Comp) -> Result<(), ()> {
    out.push(match comp.kind {
        CompKind::List => 0,
        CompKind::Set => 1,
        CompKind::Dict => 2,
        CompKind::Gen => 3,
    });
    put_expr(out, &comp.elt)?;
    put_opt_expr(out, comp.value.as_ref())?;
    put_u32(out, u32::try_from(comp.fors.len()).map_err(|_| ())?);
    for clause in &comp.fors {
        put_expr(out, &clause.target)?;
        put_expr(out, &clause.iter)?;
        put_exprs(out, &clause.ifs)?;
    }
    put_u32(out, comp.lines.0);
    put_u32(out, comp.lines.1);
    Ok(())
}

#[cfg(test)]
fn put_pattern(out: &mut Vec<u8>, pattern: &Pattern) -> Result<(), ()> {
    match pattern {
        Pattern::Any => {
            out.push(0);
            Ok(())
        }
        Pattern::Bind(inner, name) => {
            out.push(1);
            put_flag(out, inner.is_some());
            if let Some(inner) = inner {
                put_pattern(out, inner)?;
            }
            put_name(out, name);
            Ok(())
        }
        Pattern::Value(expr) => {
            out.push(2);
            put_expr(out, expr)
        }
        Pattern::Is(value) => {
            out.push(3);
            put_value(out, value)
        }
        Pattern::Or(parts) => {
            out.push(4);
            put_u32(out, u32::try_from(parts.len()).map_err(|_| ())?);
            for part in parts {
                put_pattern(out, part)?;
            }
            Ok(())
        }
        Pattern::Sequence(parts) => {
            out.push(5);
            put_u32(out, u32::try_from(parts.len()).map_err(|_| ())?);
            for part in parts {
                put_pattern(out, part)?;
            }
            Ok(())
        }
        Pattern::Star(name) => {
            out.push(6);
            put_opt_name(out, name.as_ref());
            Ok(())
        }
        Pattern::Mapping(items, rest) => {
            out.push(7);
            put_u32(out, u32::try_from(items.len()).map_err(|_| ())?);
            for (key, part) in items {
                put_expr(out, key)?;
                put_pattern(out, part)?;
            }
            put_opt_name(out, rest.as_ref());
            Ok(())
        }
        Pattern::Class(class, positional, keywords) => {
            out.push(8);
            put_expr(out, class)?;
            put_u32(out, u32::try_from(positional.len()).map_err(|_| ())?);
            for part in positional {
                put_pattern(out, part)?;
            }
            put_u32(out, u32::try_from(keywords.len()).map_err(|_| ())?);
            for (name, part) in keywords {
                put_bytes(out, name.as_bytes());
                put_pattern(out, part)?;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
fn put_fparts(out: &mut Vec<u8>, parts: &[FPart]) -> Result<(), ()> {
    put_u32(out, u32::try_from(parts.len()).map_err(|_| ())?);
    for part in parts {
        put_fpart(out, part)?;
    }
    Ok(())
}

#[cfg(test)]
fn put_fpart(out: &mut Vec<u8>, part: &FPart) -> Result<(), ()> {
    match part {
        FPart::Lit(text) => {
            out.push(0);
            put_bytes(out, text.as_bytes());
        }
        FPart::Field { expr, conversion, spec, debug } => {
            out.push(1);
            put_expr(out, expr)?;
            out.push(conversion.map_or(0, |letter| u8::try_from(letter).unwrap_or(0)));
            put_flag(out, spec.is_some());
            if let Some(spec) = spec {
                put_fparts(out, spec)?;
            }
            put_flag(out, debug.is_some());
            if let Some(debug) = debug {
                put_bytes(out, debug.as_bytes());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
fn put_value(out: &mut Vec<u8>, value: &Value) -> Result<(), ()> {
    match value {
        Value::None => {
            out.push(0);
            Ok(())
        }
        Value::Ellipsis => {
            out.push(1);
            Ok(())
        }
        Value::Bool(flag) => {
            out.push(2);
            put_flag(out, *flag);
            Ok(())
        }
        Value::Int(number) => {
            out.push(3);
            out.extend_from_slice(&number.to_le_bytes());
            Ok(())
        }
        Value::Float(number) => {
            out.push(4);
            out.extend_from_slice(&number.to_bits().to_le_bytes());
            Ok(())
        }
        Value::Str(text) => {
            out.push(5);
            put_bytes(out, text.as_bytes());
            Ok(())
        }
        Value::Bytes(bytes) => {
            out.push(6);
            put_bytes(out, bytes);
            Ok(())
        }
        Value::BigInt(number) => {
            out.push(7);
            put_bytes(out, &number.to_signed_bytes_le());
            Ok(())
        }
        _ => Err(()),
    }
}

#[cfg(test)]
fn put_binop(out: &mut Vec<u8>, op: BinOp) {
    out.push(match op {
        BinOp::Add => 0,
        BinOp::Sub => 1,
        BinOp::Mul => 2,
        BinOp::Div => 3,
        BinOp::FloorDiv => 4,
        BinOp::Mod => 5,
        BinOp::Pow => 6,
        BinOp::LShift => 7,
        BinOp::RShift => 8,
        BinOp::BitAnd => 9,
        BinOp::BitOr => 10,
        BinOp::BitXor => 11,
        BinOp::MatMul => 12,
    });
}

#[cfg(test)]
fn put_cmp(out: &mut Vec<u8>, op: CmpOp) {
    out.push(match op {
        CmpOp::Eq => 0,
        CmpOp::Ne => 1,
        CmpOp::Lt => 2,
        CmpOp::Le => 3,
        CmpOp::Gt => 4,
        CmpOp::Ge => 5,
        CmpOp::In => 6,
        CmpOp::NotIn => 7,
        CmpOp::Is => 8,
        CmpOp::IsNot => 9,
    });
}

#[cfg(test)]
fn put_unary(out: &mut Vec<u8>, op: UnaryOp) {
    out.push(match op {
        UnaryOp::Neg => 0,
        UnaryOp::Pos => 1,
        UnaryOp::Invert => 2,
        UnaryOp::Not => 3,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_library_snapshot() {
        if std::env::var_os("PR_YTHON_WRITE_SNAPSHOT").is_none() {
            return;
        }
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/py/data/library.snap");
        let count = write_snapshot(&path).expect("snapshot");
        assert!(count >= 10, "froze {count} modules");
    }

    #[test]
    fn snapshot_restores_argparse_when_present() {
        let Some(entry) = find("argparse") else { return };
        let source = installed_source("argparse").expect("argparse source");
        if hash(source.as_bytes()) != entry.hash {
            return;
        }
        let module = restore("argparse", &source, 1 << 20).expect("restore");
        assert!(!module.body.is_empty());
        assert!(restore("argparse", "changed", 1 << 20).is_none());
    }

    #[test]
    fn snapshot_restores_every_frozen_module() {
        let mut reader = Reader { data: SNAPSHOT, pos: 0 };
        if reader.take(MAGIC.len()) != Some(MAGIC.as_slice()) {
            return;
        }
        let count = reader.u32().expect("count");
        let mut restored = 0;
        for _ in 0..count {
            let name = reader.text().expect("name").to_string();
            let stored = reader.array32().expect("hash");
            let span_count = reader.u32().expect("spans");
            for _ in 0..span_count {
                let _ = reader.u32();
                let _ = reader.u32();
            }
            let _ = reader.bytes();
            let Some(source) = installed_source(&name) else { continue };
            if hash(source.as_bytes()) != stored {
                continue;
            }
            let module = restore(&name, &source, 1 << 20).unwrap_or_else(|| panic!("could not restore {name}"));
            assert!(!module.body.is_empty() || name == "colorsys", "{name}");
            restored += 1;
        }
        assert!(restored >= 10, "restored {restored}");
    }

    fn installed_source(name: &str) -> Option<String> {
        let library = stdlib_directory().ok()?;
        let file = library_file(&library, name);
        let source = std::fs::read_to_string(file).ok()?;
        Some(super::super::imports::needed(name, source))
    }
}
