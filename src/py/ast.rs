//! Syntax tree for the supported Python subset. Names are resolved to slots after parsing.

use super::value::Value;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Var {
    Unresolved,
    /// A frame slot. The slot may hold a cell when an inner scope captures it.
    Local(u32),
    /// A captured cell from the function's closure.
    Free(u32),
    Global(u32),
}

#[derive(Debug)]
pub struct Name {
    pub id: Rc<str>,
    pub var: Cell<Var>,
}

impl Name {
    pub fn new(id: Rc<str>) -> Self {
        Self {
            id,
            var: Cell::new(Var::Unresolved),
        }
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
    Kw(Rc<str>, Expr),
    StarStar(Expr),
}

#[derive(Debug)]
pub enum FPart {
    Lit(Rc<str>),
    Field {
        expr: Expr,
        conversion: Option<char>,
        spec: Option<Vec<FPart>>,
        /// Text emitted for the `=` debugging form.
        debug: Option<Rc<str>>,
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
}

#[derive(Debug, Default)]
pub struct ScopeInfo {
    pub slots: Cell<u32>,
    /// Slots that hold cells because an inner scope captures them.
    pub cells: std::cell::RefCell<Vec<u32>>,
    /// Where each closure cell comes from in the defining scope.
    pub captures: std::cell::RefCell<Vec<Var>>,
}

#[derive(Debug)]
pub struct Param {
    pub name: Name,
    pub default: Option<Expr>,
}

#[derive(Debug)]
pub struct FuncDef {
    pub name: Rc<str>,
    pub params: Vec<Param>,
    pub vararg: Option<Name>,
    /// Number of leading params that can be passed positionally.
    pub positional: usize,
    pub kwarg: Option<Name>,
    pub body: Vec<Stmt>,
    pub scope: ScopeInfo,
    pub is_lambda: bool,
}

#[derive(Debug)]
pub enum Expr {
    Const(Value),
    Name(Name),
    Attr(Box<Expr>, Rc<str>),
    Sub(Box<Expr>, Box<Expr>),
    Slice(Option<Box<Expr>>, Option<Box<Expr>>, Option<Box<Expr>>),
    Call(Box<Expr>, Vec<Arg>),
    Bin(BinOp, Box<Expr>, Box<Expr>),
    Unary(UnaryOp, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Compare(Box<Expr>, Vec<(CmpOp, Expr)>),
    IfExp(Box<Expr>, Box<Expr>, Box<Expr>),
    Lambda(Rc<FuncDef>),
    Tuple(Vec<Expr>),
    List(Vec<Expr>),
    Set(Vec<Expr>),
    /// `None` keys denote `**mapping` unpacking.
    Dict(Vec<(Option<Expr>, Expr)>),
    Starred(Box<Expr>),
    Comp(Rc<Comp>),
    FStr(Vec<FPart>),
    Walrus(Name, Box<Expr>),
}

#[derive(Debug)]
pub struct ExceptClause {
    pub kind: Option<Expr>,
    pub name: Option<Name>,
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
    /// Function name, definition and decorators (outermost first).
    Def(Name, Rc<FuncDef>, Vec<Expr>),
    Class(Name, Rc<ClassDef>),
    /// Dotted module, bound name, and whether the binding is the full dotted module (`as`).
    Import(Vec<(Rc<str>, Name, bool)>),
    /// Module, then (imported attribute, bound name).
    ImportFrom(Rc<str>, Vec<(Rc<str>, Name)>),
    Global(Vec<Rc<str>>),
    Nonlocal(Vec<Rc<str>>),
    Del(Vec<Expr>),
    Assert(Expr, Option<Expr>),
}

#[derive(Debug)]
pub struct ClassDef {
    pub name: Rc<str>,
    pub bases: Vec<Expr>,
    pub keywords: Vec<(Rc<str>, Expr)>,
    pub body: Vec<Stmt>,
    pub scope: ScopeInfo,
    pub decorators: Vec<Expr>,
    /// Names bound in the class body, indexed by frame slot (filled by the resolver).
    pub slot_names: RefCell<Vec<Rc<str>>>,
    /// Annotated class-level names in source order, with the ClassVar/InitVar flag.
    pub fields: Vec<(Rc<str>, bool)>,
    /// Defined inside a function (its qualified name is not known natively).
    pub nested: Cell<bool>,
}

#[derive(Debug)]
pub struct Stmt {
    pub line: u32,
    pub kind: StmtKind,
}

#[derive(Debug)]
pub struct Module {
    pub body: Vec<Stmt>,
    pub scope: ScopeInfo,
}
