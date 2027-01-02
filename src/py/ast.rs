//! Syntax tree for the supported Python subset. Names are resolved to slots after parsing.

use super::attrs::AttrName;
use super::shared::Text;
use super::value::Value;
use std::cell::{Cell, OnceCell, RefCell};
use std::ops::{Deref, Range};
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Var {
    Unresolved,
    /// A frame slot. The slot may hold a cell when an inner scope captures it.
    Local(u32),
    /// A captured cell from the function's closure.
    Free(u32),
    Global(u32),
    /// What a class body reads: its frame's slot, or the global while nothing is in there.
    Class(u16, u16),
}

#[derive(Debug)]
pub struct Name {
    pub id: Text,
    pub var: Cell<Var>,
    pub dict_index: Cell<usize>,
    /// Whether nothing else mentions this local variable, and this runs once in a call at most.
    pub only: Cell<bool>,
}

impl Name {
    pub const fn new(id: Text) -> Self {
        Self { id, var: Cell::new(Var::Unresolved), dict_index: Cell::new(usize::MAX), only: Cell::new(false) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Mod,
    Pow,
    LShift,
    RShift,
    BitAnd,
    BitOr,
    BitXor,
    MatMul,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    NotIn,
    Is,
    IsNot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Pos,
    Invert,
    Not,
}

#[derive(Debug)]
pub enum Arg {
    Pos(Expr),
    Star(Expr),
    Kw(Text, Expr),
    StarStar(Expr),
}

#[derive(Debug)]
pub enum FPart {
    Lit(Text),
    Field {
        expr: Expr,
        conversion: Option<char>,
        spec: Option<Vec<Self>>,
        /// Text emitted for the `=` debugging form.
        debug: Option<Text>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompKind {
    List,
    Set,
    Dict,
    Gen,
}

#[derive(Debug)]
pub struct CompFor {
    pub target: Expr,
    pub iter: Expr,
    pub ifs: Vec<Expr>,
}

#[derive(Debug)]
pub struct Comp {
    pub kind: CompKind,
    pub elt: Expr,
    /// Dict comprehensions store the value expression here.
    pub value: Option<Expr>,
    pub fors: Vec<CompFor>,
    pub scope: ScopeInfo,
    /// First and last source lines: a generator expression's frame reports the line it runs.
    pub lines: (u32, u32),
    /// Items the native tier was offered, or `u32::MAX` when it could not compile this.
    pub native_items: Cell<u32>,
}

#[derive(Debug, Default)]
pub struct ScopeInfo {
    pub slots: Cell<u32>,
    /// Slots that hold cells because an inner scope captures them.
    pub cells: RefCell<Vec<u32>>,
    /// Whether an inner scope assigns any of them.
    pub reassigned: Cell<bool>,
    /// Where each closure cell comes from in the defining scope.
    pub captures: RefCell<Vec<Var>>,
    /// Whether it calls `super()`, so that its frames need the class that defines the method.
    pub calls_super: Cell<bool>,
}

#[derive(Debug)]
pub struct Param {
    pub name: Name,
    pub default: Option<Expr>,
}

/// Where the body of a function is in the source of its module, and its first line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Later {
    pub range: Range<usize>,
    pub line: u32,
}

/// The statements of a function. There seem to be none in one of `CPython`'s library before the
/// first call, which parses them.
#[derive(Debug, Default)]
pub struct Body {
    statements: OnceCell<Vec<Stmt>>,
    later: Option<Later>,
}

impl From<Vec<Stmt>> for Body {
    fn from(statements: Vec<Stmt>) -> Self {
        Self { statements: OnceCell::from(statements), later: None }
    }
}

impl From<Later> for Body {
    fn from(later: Later) -> Self {
        Self { statements: OnceCell::new(), later: Some(later) }
    }
}

impl Deref for Body {
    type Target = [Stmt];

    #[inline]
    fn deref(&self) -> &[Stmt] {
        self.statements.get().map_or(&[], Vec::as_slice)
    }
}

impl Body {
    /// The statements, if they are parsed.
    #[inline]
    pub fn parsed(&self) -> Option<&[Stmt]> {
        self.statements.get().map(Vec::as_slice)
    }

    /// The statements, if they are parsed and can still be changed.
    pub fn parsed_mut(&mut self) -> Option<&mut [Stmt]> {
        self.statements.get_mut().map(Vec::as_mut_slice)
    }

    /// Where the statements are that are not parsed yet.
    pub fn later(&self) -> Option<&Later> {
        self.later.as_ref().filter(|_| self.statements.get().is_none())
    }

    /// Gives it the statements that it did not have yet.
    pub fn fill(&self, statements: Vec<Stmt>) {
        // It has them already if parsing them called it, which nothing does.
        let _ = self.statements.set(statements);
    }

    /// A line of it, other than in a lambda that is not called yet.
    pub fn line(&self) -> Option<u32> {
        self.first().map(|stmt| stmt.line).or_else(|| self.later().map(|later| later.line))
    }
}

#[derive(Debug)]
pub struct FuncDef {
    pub name: Text,
    /// The name as tracebacks show it.
    pub label: &'static str,
    pub params: Vec<Param>,
    pub vararg: Option<Name>,
    /// Number of leading params that can be passed positionally.
    pub positional: usize,
    /// Number of leading params that no keyword argument can name.
    pub unnamed: usize,
    pub kwarg: Option<Name>,
    pub body: Body,
    /// Whether it yields, so that calls only make a generator.
    pub generator: bool,
    /// Whether a statement in it may notice that the generator is given up at a `yield` inside.
    pub notices: bool,
    /// Whether the body is only `return something[...]`, which `call_one` may have a shortcut for.
    pub returns_item: bool,
    pub scope: ScopeInfo,
    /// The native tier's progress towards compiling it, or `u32::MAX` once that failed: functions
    /// are nearly always called with one signature, so one failure stops the attempts.
    pub native_calls: std::cell::Cell<u32>,
}

impl FuncDef {
    /// Gives it its body.
    pub fn set_body(&mut self, body: Vec<Stmt>) {
        self.returns_item =
            matches!(body.as_slice(), [stmt] if matches!(&stmt.kind, StmtKind::Return(Some(Expr::Sub(..)))));
        self.body = body.into();
    }

    /// Whether it has a `*args` or `**kwargs` parameter.
    pub const fn collects(&self) -> bool {
        self.vararg.is_some() || self.kwarg.is_some()
    }

    /// The index of the parameter that a keyword argument `name` is for, which is also that of its
    /// slot.
    pub fn parameter(&self, name: &Text) -> Option<usize> {
        let index = self.params.iter().position(|param| Text::ptr_eq(&param.name.id, name) || param.name.id == *name);
        index.filter(|index| *index >= self.unnamed)
    }
}

#[derive(Debug)]
pub enum Expr {
    Const(Value),
    Name(Name),
    Attr(Box<Self>, Box<AttrName>),
    Sub(Box<Self>, Box<Self>),
    Slice(Option<Box<Self>>, Option<Box<Self>>, Option<Box<Self>>),
    /// The last field is the line `CPython` names for an error out of the call, or 0 where
    /// that is not simply the line the call starts on.
    Call(Box<Self>, Vec<Arg>, u32),
    Bin(BinOp, Box<Self>, Box<Self>),
    Unary(UnaryOp, Box<Self>),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
    Compare(Box<Self>, Vec<(CmpOp, Self)>),
    IfExp(Box<Self>, Box<Self>, Box<Self>),
    Lambda(Rc<FuncDef>),
    Tuple(Vec<Self>),
    List(Vec<Self>),
    Set(Vec<Self>),
    /// `None` keys denote `**mapping` unpacking.
    Dict(Vec<(Option<Self>, Self)>),
    Starred(Box<Self>),
    Comp(Rc<Comp>),
    FStr(Vec<FPart>),
    Walrus(Name, Box<Self>),
}

#[derive(Debug)]
pub struct ExceptClause {
    pub kind: Option<Expr>,
    pub name: Option<Name>,
    pub body: Vec<Stmt>,
}

#[derive(Debug)]
pub enum Pattern {
    /// `_`
    Any,
    /// A name for what matches the pattern before its `as`, if it has one.
    Bind(Option<Box<Self>>, Name),
    /// Anything equal to this.
    Value(Expr),
    /// `None`, `True` or `False` itself.
    Is(Value),
    Or(Vec<Self>),
    Sequence(Vec<Self>),
    /// The `*name` of a sequence, without a name for `*_`.
    Star(Option<Name>),
    /// Keys with the patterns for their values, and the name of `**rest`.
    Mapping(Vec<(Expr, Self)>, Option<Name>),
    /// The class, then positional and keyword patterns.
    Class(Expr, Vec<Self>, Vec<(Text, Self)>),
}

impl Pattern {
    /// Calls `visit` on the pattern and those inside of it, in evaluation order.
    pub fn walk<'a>(&'a self, visit: &mut impl FnMut(&'a Self)) {
        visit(self);
        match self {
            Self::Bind(Some(inner), _) => inner.walk(visit),
            Self::Or(parts) | Self::Sequence(parts) => parts.iter().for_each(|part| part.walk(visit)),
            Self::Mapping(items, _) => items.iter().for_each(|(_, part)| part.walk(visit)),
            Self::Class(_, positional, keywords) => {
                positional.iter().chain(keywords.iter().map(|(_, part)| part)).for_each(|part| part.walk(visit));
            }
            Self::Bind(None, _) | Self::Any | Self::Value(_) | Self::Is(_) | Self::Star(_) => {}
        }
    }

    /// The name this pattern itself binds.
    pub const fn name(&self) -> Option<&Name> {
        match self {
            Self::Bind(_, name) => Some(name),
            Self::Star(name) | Self::Mapping(_, name) => name.as_ref(),
            _ => None,
        }
    }

    /// The expressions this pattern itself evaluates.
    pub fn expressions(&self) -> impl Iterator<Item = &Expr> {
        let (one, keys) = match self {
            Self::Value(expr) | Self::Class(expr, ..) => (Some(expr), [].as_slice()),
            Self::Mapping(items, _) => (None, items.as_slice()),
            _ => (None, [].as_slice()),
        };
        one.into_iter().chain(keys.iter().map(|(key, _)| key))
    }
}

#[derive(Debug)]
pub struct Case {
    pub line: u32,
    /// As for a statement, whether the `case` line spans several lines.
    pub spans: bool,
    pub pattern: Pattern,
    pub guard: Option<Expr>,
    pub body: Vec<Stmt>,
}

#[derive(Debug)]
pub enum StmtKind {
    Expr(Expr),
    Assign(Vec<Expr>, Expr),
    AugAssign(Expr, BinOp, Expr),
    /// Annotated assignment without a value only declares the name.
    /// The flag marks `ClassVar`/`InitVar` annotations (relevant to dataclasses).
    AnnAssign(Expr, Option<Expr>, bool),
    If(Expr, Vec<Stmt>, Vec<Stmt>),
    While(Expr, Vec<Stmt>, Vec<Stmt>),
    For(Expr, Expr, Vec<Stmt>, Vec<Stmt>),
    Match(Expr, Vec<Case>),
    Break,
    Continue,
    Pass,
    Return(Option<Expr>),
    Raise(Option<Expr>, Option<Expr>),
    Try {
        body: Vec<Stmt>,
        handlers: Vec<ExceptClause>,
        orelse: Vec<Stmt>,
        finally: Vec<Stmt>,
    },
    With(Vec<(Expr, Option<Expr>)>, Vec<Stmt>),
    /// `yield value` or `yield from value`, whose result goes to the targets.
    Yield {
        targets: Vec<Expr>,
        value: Option<Expr>,
        from: bool,
    },
    /// Function name, definition and decorators (outermost first).
    Def(Name, Rc<FuncDef>, Vec<Expr>),
    Class(Name, Rc<ClassDef>),
    /// Dotted module, bound name, and whether the binding is the full dotted module (`as`).
    /// The last field says whether it is a `lazy import`.
    Import(Vec<(Text, Name, bool)>, bool),
    /// Module, then (imported attribute, bound name). The attribute is empty for a name that `*` may
    /// stand for, and there are no names if those are not known.
    ImportFrom(Text, Vec<(Text, Name)>),
    Global(Vec<Text>),
    Nonlocal(Vec<Text>),
    Del(Vec<Expr>),
    Assert(Expr, Option<Expr>),
}

#[derive(Debug)]
pub struct ClassDef {
    pub name: Text,
    pub bases: Vec<Expr>,
    pub keywords: Vec<(Text, Expr)>,
    pub body: Vec<Stmt>,
    pub scope: ScopeInfo,
    pub decorators: Vec<Expr>,
    /// Names bound in the class body, indexed by frame slot (filled by the resolver).
    pub slot_names: RefCell<Vec<Text>>,
    /// Annotated class-level names in source order, with the ClassVar/InitVar flag.
    pub fields: Vec<(Text, bool)>,
    /// Defined inside a function (its qualified name is not known natively).
    pub nested: Cell<bool>,
}

#[derive(Debug)]
pub struct Stmt {
    pub line: u32,
    /// Its logical line (for a compound statement, its header) spans several lines, so
    /// `CPython` may name another of them in a traceback.
    pub spans: bool,
    /// Whether the statement or one inside it is a `yield` of the function around it.
    pub yields: bool,
    /// For a loop, how near it is to being compiled, as `native::run_loop` counts it.
    pub heat: Cell<u32>,
    pub kind: StmtKind,
}

impl Stmt {
    pub const fn new(line: u32, spans: bool, kind: StmtKind) -> Self {
        Self { line, spans, yields: false, heat: Cell::new(0), kind }
    }
}

#[derive(Debug)]
pub struct Module {
    pub body: Vec<Stmt>,
}

impl Module {
    /// `__doc__`.
    pub fn doc(&self) -> Value {
        docstring(&self.body).unwrap_or(Value::None)
    }
}

/// The docstring of a module or class with this body, indented as `CPython`'s compiler leaves it.
pub fn docstring(body: &[Stmt]) -> Option<Value> {
    let Some(StmtKind::Expr(Expr::Const(doc @ Value::Str(text)))) = body.first().map(|statement| &statement.kind)
    else {
        return None;
    };
    if !text.starts_with([' ', '\t']) && !text.contains("\n ") && !text.contains('\t') {
        return Some(doc.clone());
    }
    let Ok(Value::Str(text)) = super::strings::expandtabs(text, None) else { return Some(doc.clone()) };
    let blanks = |line: &str| line.bytes().take_while(|byte| *byte == b' ').count();
    let lines = || text.split('\n').skip(1);
    let margin = lines().filter(|line| blanks(line) < line.len()).map(blanks).min().unwrap_or(0);
    let mut out = text.split('\n').next().unwrap_or_default().trim_start_matches(' ').to_string();
    for line in lines() {
        out.push('\n');
        out.push_str(line.get(margin.min(blanks(line))..).unwrap_or_default());
    }
    Some(Value::string(out))
}
