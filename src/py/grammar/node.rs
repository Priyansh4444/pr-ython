//! The nodes of a syntax tree, as the module `ast` has them.

use super::super::value::Value;
use super::{Pos, Span};
use std::rc::Rc;

macro_rules! kinds {
    ($($group:literal { $($kind:ident $(= $name:literal)? $fields:literal)* })*) => {
        /// A class of nodes.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Kind { $($($kind),*),* }

        /// Every class with its base class and its fields. A field that may be left out ends in
        /// `?`, a list in `*`.
        pub const CLASSES: &[Class] = &[$($(
            Class { kind: Kind::$kind, name: first(&[$($name,)? stringify!($kind)]), base: $group, fields: $fields }
        ),*),*];
    };
}

#[derive(Debug)]
pub struct Class {
    pub kind: Kind,
    pub name: &'static str,
    pub base: &'static str,
    pub fields: &'static str,
}

const fn first(names: &[&'static str]) -> &'static str {
    match names {
        [name, ..] => name,
        [] => "",
    }
}

kinds! {
    "mod" {
        Module "body* type_ignores*"
        Expression "body"
    }
    "stmt" {
        FunctionDef "name args body* decorator_list* returns? type_comment? type_params*"
        AsyncFunctionDef "name args body* decorator_list* returns? type_comment? type_params*"
        ClassDef "name bases* keywords* body* decorator_list* type_params*"
        Return "value?"
        Delete "targets*"
        Assign "targets* value type_comment?"
        TypeAlias "name type_params* value"
        AugAssign "target op value"
        AnnAssign "target annotation value? simple"
        For "target iter body* orelse* type_comment?"
        AsyncFor "target iter body* orelse* type_comment?"
        While "test body* orelse*"
        If "test body* orelse*"
        With "items* body* type_comment?"
        AsyncWith "items* body* type_comment?"
        Match "subject cases*"
        Raise "exc? cause?"
        Try "body* handlers* orelse* finalbody*"
        TryStar "body* handlers* orelse* finalbody*"
        Assert "test msg?"
        Import "names* is_lazy?"
        ImportFrom "module? names* level? is_lazy?"
        Global "names*"
        Nonlocal "names*"
        Expr "value"
        Pass ""
        Break ""
        Continue ""
    }
    "expr" {
        BoolOp "op values*"
        NamedExpr "target value"
        BinOp "left op right"
        UnaryOp "op operand"
        Lambda "args body"
        IfExp "test body orelse"
        Dict "keys* values*"
        Set "elts*"
        ListComp "elt generators*"
        SetComp "elt generators*"
        DictComp "key value? generators*"
        GeneratorExp "elt generators*"
        Await "value"
        Yield "value?"
        YieldFrom "value"
        Compare "left ops* comparators*"
        Call "func args* keywords*"
        FormattedValue "value conversion format_spec?"
        JoinedStr "values*"
        Constant "value kind?"
        Attribute "value attr ctx"
        Subscript "value slice ctx"
        Starred "value ctx"
        Name "id ctx"
        List "elts* ctx"
        Tuple "elts* ctx"
        Slice "lower? upper? step?"
    }
    "expr_context" { Load "" Store "" Del "" }
    "boolop" { And "" Or "" }
    "operator" {
        Add "" Sub "" Mult "" MatMult "" Div "" Mod "" Pow "" LShift "" RShift "" BitOr "" BitXor "" BitAnd ""
        FloorDiv ""
    }
    "unaryop" { Invert "" Not "" UAdd "" USub "" }
    "cmpop" { Eq "" NotEq "" Lt "" LtE "" Gt "" GtE "" Is "" IsNot "" In "" NotIn "" }
    "excepthandler" { ExceptHandler "type? name? body*" }
    "pattern" {
        MatchValue "value"
        MatchSingleton "value"
        MatchSequence "patterns*"
        MatchMapping "keys* patterns* rest?"
        MatchClass "cls patterns* kwd_attrs* kwd_patterns*"
        MatchStar "name?"
        MatchAs "pattern? name?"
        MatchOr "patterns*"
    }
    "type_param" {
        TypeVar "name bound? default_value?"
        ParamSpec "name default_value?"
        TypeVarTuple "name default_value?"
    }
    "AST" {
        Comprehension = "comprehension" "target iter ifs* is_async"
        Arguments = "arguments" "posonlyargs* args* vararg? kwonlyargs* kw_defaults* kwarg? defaults*"
        Arg = "arg" "arg annotation? type_comment?"
        Keyword = "keyword" "arg? value"
        Alias = "alias" "name asname?"
        Withitem = "withitem" "context_expr optional_vars?"
        MatchCase = "match_case" "pattern guard? body*"
    }
}

/// The kind with this name.
pub fn named(name: &str) -> Option<Kind> {
    CLASSES.iter().find(|class| class.name == name).map(|class| class.kind)
}

#[derive(Debug)]
pub struct Node {
    pub kind: Kind,
    pub fields: Vec<Item>,
    pub start: Pos,
    pub end: Pos,
}

impl Node {
    pub fn field(&self, index: usize) -> &Item {
        self.fields.get(index).unwrap_or(&Item::Nothing)
    }
}

/// What a rule or a part of one gives.
#[derive(Debug, Clone)]
pub enum Item {
    Nothing,
    /// A match without a value that anything needs.
    Matched,
    /// The token at this place.
    Token(usize),
    /// An operator or a context.
    Mark(Kind),
    /// A constant or an identifier.
    Value(Value),
    /// A complex number without a real part.
    Imaginary,
    Node(Rc<Node>),
    List(Rc<Vec<Self>>),
}

impl Item {
    pub fn list(items: Vec<Self>) -> Self {
        Self::List(Rc::new(items))
    }

    pub fn text(text: &str) -> Self {
        Self::Value(Value::str(text))
    }

    /// The items of a list; none if it is missing.
    pub fn items(&self) -> &[Self] {
        if let Self::List(items) = self { items } else { &[] }
    }

    pub fn make(kind: Kind, fields: Vec<Self>, span: Span) -> Self {
        Self::Node(Rc::new(Node { kind, fields, start: span.start, end: span.end }))
    }

    pub const fn node(&self) -> Option<&Rc<Node>> {
        if let Self::Node(node) = self { Some(node) } else { None }
    }

    /// The node if it is of this kind.
    pub fn of(&self, kind: Kind) -> Option<&Rc<Node>> {
        self.node().filter(|node| node.kind == kind)
    }

    pub const fn is_nothing(&self) -> bool {
        matches!(self, Self::Nothing)
    }

    pub fn as_str(&self) -> Option<&str> {
        if let Self::Value(Value::Str(text)) = self { Some(text) } else { None }
    }
}
