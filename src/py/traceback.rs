//! What a traceback shows of the program: the line that failed and the marks under it.
//!
//! While an error leaves its frames, the interpreter notes the innermost expression or statement
//! that failed in each. When the report is written, the grammar of `CPython` gives their places in
//! the source, and the marks follow as its `traceback.py` puts them.

use super::ast::{Arg, Expr, FPart, FuncDef, Module, Stmt, StmtKind};
use super::grammar::node::{CLASSES, Item, Kind, Node};
use super::grammar::{Origin, Pos, parse};
use super::imports;
use super::shared::Text;
use super::value::{ExcKind, ExcObj, Value};
use std::cell::{OnceCell, RefCell};
use std::cmp::Reverse;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::iter::once;
use std::ops::Range;
use std::rc::Rc;

/// The compiler calls a method with more arguments than this like any other function.
const MANY: usize = 29;

/// What failed in a frame: the address of an expression or a statement.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    /// How many frames there are up to this one.
    pub depth: usize,
    pub at: usize,
}

/// A frame of a traceback.
#[derive(Clone, Copy)]
pub struct Frame<'a> {
    pub line: u32,
    /// What failed, if it was not in compiled code.
    pub at: Option<usize>,
    /// The function whose frame is below, even if that is the library's.
    pub below: Option<&'a str>,
}

/// How a frame is shown.
#[derive(Clone, PartialEq, Eq)]
pub struct Shown {
    pub line: u32,
    /// The lines of the source with the marks.
    pub text: String,
}

/// The trees of the sources that a traceback shows, by the index of the module.
#[derive(Default)]
pub struct Trees(RefCell<HashMap<Option<usize>, Rc<Tree>>>);

/// The tree with the places in a source, once that is needed.
#[derive(Default)]
pub struct Tree(OnceCell<Option<Rc<Node>>>);

impl Trees {
    pub fn of(&self, module: Option<usize>) -> Rc<Tree> {
        self.0.borrow_mut().entry(module).or_default().clone()
    }
}

/// A source and the program made of it.
#[derive(Clone, Copy)]
pub struct Source<'a> {
    pub text: &'a str,
    pub module: &'a Module,
    /// Whether it is not kept, so that only the numbers of its lines are shown.
    pub unseen: bool,
}

/// The source between two places.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Span {
    start: Pos,
    end: Pos,
}

impl From<&Node> for Span {
    fn from(node: &Node) -> Self {
        Self { start: node.start, end: node.end }
    }
}

// ------------------------------------------------------------------ the program's own tree

/// The kind of node that an expression is.
const fn kind(expr: &Expr) -> Option<Kind> {
    Some(match expr {
        Expr::Name(_) => Kind::Name,
        Expr::Attr(..) => Kind::Attribute,
        Expr::Sub(..) => Kind::Subscript,
        Expr::Call(..) => Kind::Call,
        Expr::Bin(..) => Kind::BinOp,
        Expr::Unary(..) => Kind::UnaryOp,
        Expr::Compare(..) => Kind::Compare,
        Expr::Dict(_) => Kind::Dict,
        Expr::Set(_) => Kind::Set,
        // Stands for the other kinds of comprehensions as well.
        Expr::Comp(_) => Kind::ListComp,
        _ => return None,
    })
}

/// Calls `visit` on an expression and those inside of it, in the order of the source.
fn walk<'a>(expr: &'a Expr, visit: &mut impl FnMut(&'a Expr)) {
    visit(expr);
    match expr {
        Expr::Const(_) | Expr::Name(_) => {}
        Expr::Attr(inner, _) | Expr::Starred(inner) | Expr::Unary(_, inner) | Expr::Walrus(_, inner) => {
            walk(inner, visit);
        }
        Expr::Sub(a, b) | Expr::Bin(_, a, b) | Expr::And(a, b) | Expr::Or(a, b) => {
            walk(a, visit);
            walk(b, visit);
        }
        Expr::Slice(a, b, c) => walk_all([a, b, c].into_iter().flatten().map(|part| &**part), visit),
        Expr::Call(function, args, _) => {
            walk(function, visit);
            for Arg::Pos(value) | Arg::Star(value) | Arg::Kw(_, value) | Arg::StarStar(value) in args {
                walk(value, visit);
            }
        }
        Expr::Compare(first, rest) => {
            walk(first, visit);
            walk_all(rest.iter().map(|(_, value)| value), visit);
        }
        Expr::IfExp(condition, a, b) => walk_all([&**a, condition, b], visit),
        Expr::Lambda(def) => {
            walk_defaults(def, visit);
            for stmt in def.body.iter() {
                walk_own(stmt, visit);
            }
        }
        Expr::Tuple(items) | Expr::List(items) | Expr::Set(items) => walk_all(items, visit),
        Expr::Dict(items) => {
            for (key, value) in items {
                walk_all(key.iter().chain([value]), visit);
            }
        }
        Expr::Comp(comp) => {
            walk_all(once(&comp.elt).chain(&comp.value), visit);
            for clause in &comp.fors {
                walk_all([&clause.target, &clause.iter].into_iter().chain(&clause.ifs), visit);
            }
        }
        Expr::FStr(parts) => walk_parts(parts, visit),
    }
}

fn walk_all<'a>(parts: impl IntoIterator<Item = &'a Expr>, visit: &mut impl FnMut(&'a Expr)) {
    for part in parts {
        walk(part, visit);
    }
}

fn walk_defaults<'a>(def: &'a FuncDef, visit: &mut impl FnMut(&'a Expr)) {
    walk_all(def.params.iter().filter_map(|param| param.default.as_ref()), visit);
}

fn walk_parts<'a>(parts: &'a [FPart], visit: &mut impl FnMut(&'a Expr)) {
    for part in parts {
        if let FPart::Field { expr, spec, .. } = part {
            walk(expr, visit);
            if let Some(spec) = spec {
                walk_parts(spec, visit);
            }
        }
    }
}

/// Calls `visit` on the expressions of a statement, without those of the statements inside of it.
fn walk_own<'a>(stmt: &'a Stmt, visit: &mut impl FnMut(&'a Expr)) {
    let mut each = |expr: &'a Expr| walk(expr, visit);
    match &stmt.kind {
        StmtKind::Expr(expr) | StmtKind::If(expr, ..) | StmtKind::While(expr, ..) => each(expr),
        StmtKind::Assign(targets, value) => targets.iter().chain([value]).for_each(each),
        StmtKind::AugAssign(a, _, b) | StmtKind::For(a, b, ..) => [a, b].into_iter().for_each(each),
        StmtKind::AnnAssign(target, value, _) => once(target).chain(value).for_each(each),
        StmtKind::Yield { targets, value, .. } => targets.iter().chain(value).for_each(each),
        StmtKind::Return(value) => value.iter().for_each(each),
        StmtKind::Raise(error, cause) => error.iter().chain(cause).for_each(each),
        StmtKind::Assert(test, message) => once(test).chain(message).for_each(each),
        StmtKind::Try { handlers, .. } => handlers.iter().filter_map(|handler| handler.kind.as_ref()).for_each(each),
        StmtKind::With(items, _) => {
            items.iter().flat_map(|(context, target)| once(context).chain(target)).for_each(each);
        }
        StmtKind::Match(subject, cases) => {
            each(subject);
            for case in cases {
                case.pattern.walk(&mut |part| part.expressions().for_each(&mut each));
                case.guard.iter().for_each(&mut each);
            }
        }
        StmtKind::Def(_, def, decorators) => {
            decorators.iter().for_each(each);
            walk_defaults(def, visit);
        }
        StmtKind::Class(_, def) => {
            let keywords = def.keywords.iter().map(|(_, value)| value);
            def.decorators.iter().chain(&def.bases).chain(keywords).for_each(each);
        }
        StmtKind::Del(targets) => targets.iter().for_each(each),
        StmtKind::Import(..)
        | StmtKind::ImportFrom(..)
        | StmtKind::Global(_)
        | StmtKind::Nonlocal(_)
        | StmtKind::Break
        | StmtKind::Continue
        | StmtKind::Pass => {}
    }
}

/// Whether what fails in a statement may be in another line than its first.
fn spans(stmt: &Stmt) -> bool {
    stmt.spans || matches!(&stmt.kind, StmtKind::Match(_, cases) if cases.iter().any(|case| case.spans))
}

/// Calls `visit` on all statements.
fn statements<'a>(body: &'a [Stmt], visit: &mut impl FnMut(&'a Stmt)) {
    for stmt in body {
        visit(stmt);
        let blocks: [&[Stmt]; 3] = match &stmt.kind {
            StmtKind::If(_, a, b) | StmtKind::While(_, a, b) | StmtKind::For(_, _, a, b) => [a, b, &[]],
            StmtKind::With(_, body) => [body, &[], &[]],
            StmtKind::Def(_, def, _) => [&def.body, &[], &[]],
            StmtKind::Class(_, def) => [&def.body, &[], &[]],
            StmtKind::Try { body, handlers, orelse, finally } => {
                statements(body, visit);
                for handler in handlers {
                    statements(&handler.body, visit);
                }
                [orelse, finally, &[]]
            }
            StmtKind::Match(_, cases) => {
                for case in cases {
                    statements(&case.body, visit);
                }
                continue;
            }
            _ => continue,
        };
        for block in blocks {
            statements(block, visit);
        }
    }
}

/// What failed, in the tree that the program runs from.
struct Failed<'a> {
    stmt: &'a Stmt,
    /// The expression, unless it was the statement itself.
    expr: Option<&'a Expr>,
    /// Which of the statements that start in its line it is, and how many there are.
    statement: (usize, usize),
    /// Which of the expressions of its kind in the statement it is, and how many there are.
    expression: (usize, usize),
}

impl<'a> Failed<'a> {
    fn find(module: &'a Module, at: usize) -> Option<Self> {
        let mut found: Option<Self> = None;
        let (mut line, mut count) = (0, 0_usize);
        statements(&module.body, &mut |stmt| {
            if let Some(found) = found.as_mut().filter(|found| found.stmt.line == stmt.line) {
                found.statement.1 = found.statement.1.saturating_add(1);
            }
            count = if stmt.line == line { count.saturating_add(1) } else { 0 };
            line = stmt.line;
            if found.is_some() {
                return;
            }
            let statement = (count, count.saturating_add(1));
            if std::ptr::from_ref(stmt).addr() == at {
                found = Some(Self { stmt, expr: None, statement, expression: (0, 0) });
                return;
            }
            let mut expr = None;
            walk_own(stmt, &mut |other| {
                if std::ptr::from_ref(other).addr() == at {
                    expr = Some(other);
                }
            });
            let Some(expr) = expr else { return };
            let (mut place, mut all) = (0, 0_usize);
            walk_own(stmt, &mut |other| {
                if std::ptr::eq(expr, other) {
                    place = all;
                }
                all = all.saturating_add(usize::from(kind(other) == kind(expr)));
            });
            found = Some(Self { stmt, expr: Some(expr), statement, expression: (place, all) });
        });
        found
    }
}

/// The variables of the functions around an expression, or `None` if it is not in a plain function.
pub fn variables(body: &[Stmt], at: usize) -> Option<Vec<Text>> {
    let holds = |body: &[Stmt]| {
        let mut found = false;
        let mut look = |expr: &Expr| found |= std::ptr::from_ref(expr).addr() == at;
        statements(body, &mut |stmt| walk_own(stmt, &mut look));
        found
    };
    let (mut names, mut plain) = (Vec::new(), false);
    statements(body, &mut |stmt| match &stmt.kind {
        StmtKind::Def(_, def, _) if holds(&def.body) => {
            plain = true;
            let others = def.vararg.iter().chain(&def.kwarg);
            names.extend(def.params.iter().map(|param| &param.name).chain(others).map(|name| name.id.clone()));
            names.extend(super::resolve::bound_names(&def.body).unwrap_or_default());
        }
        StmtKind::Class(_, def) if holds(&def.body) => plain = false,
        _ => {}
    });
    plain.then_some(names)
}

/// Whether an attribute of the variable `self` was missing where an exception was raised, or `None`
/// if the program has such a variable there, which may be the same object.
pub fn through_self(body: &[Stmt], exc: &ExcObj) -> Option<bool> {
    let frames = exc.traceback.borrow();
    let at = exc.place(frames.len());
    let mut itself = false;
    statements(body, &mut |stmt| {
        walk_own(stmt, &mut |expr| {
            if Some(std::ptr::from_ref(expr).addr()) == at {
                let access = if let Expr::Call(function, ..) = expr { function } else { expr };
                itself |= matches!(access, Expr::Attr(owner, _)
                    if matches!(&**owner, Expr::Name(name) if *name.id == *"self"));
            }
        });
    });
    let (function, line) = frames.last()?;
    let has_self = || variables(body, at?).map(|names| names.iter().any(|name| **name == *"self"));
    let outside = *function == "<module>" && imports::place(*line).0.is_none();
    if itself { Some(true) } else { (outside || has_self() == Some(false)).then_some(false) }
}

// ------------------------------------------------------------------ the tree with places

fn is_statement(kind: Kind) -> bool {
    CLASSES.iter().any(|class| class.kind == kind && class.base == "stmt")
}

/// The nodes directly below one, other than annotations, which do not run.
fn below(node: &Node, visit: &mut impl FnMut(&Rc<Node>)) {
    fn each(item: &Item, visit: &mut impl FnMut(&Rc<Node>)) {
        match item {
            Item::Node(node) => visit(node),
            Item::List(items) => items.iter().for_each(|item| each(item, visit)),
            _ => {}
        }
    }
    let skipped = match node.kind {
        Kind::Arg => return,
        Kind::AnnAssign => Some(1),
        Kind::FunctionDef => Some(4),
        _ => None,
    };
    let fields = node.fields.iter().enumerate().filter(|(index, _)| Some(*index) != skipped);
    fields.for_each(|(_, item)| each(item, visit));
}

/// The nodes of a tree that `wanted` holds for, in the order of the source.
fn nodes(tree: &Node, inside: impl Fn(&Node) -> bool, wanted: impl Fn(&Node) -> bool) -> Vec<Rc<Node>> {
    let mut found = Vec::new();
    let mut rest = Vec::new();
    below(tree, &mut |node| rest.push(node.clone()));
    while let Some(node) = rest.pop() {
        if inside(&node) {
            below(&node, &mut |node| rest.push(node.clone()));
        }
        if wanted(&node) {
            found.push(node);
        }
    }
    let place = |pos: Pos| (pos.line, pos.column);
    found.sort_by_key(|node| (place(node.start), Reverse(place(node.end))));
    found
}

/// The expressions of this kind in a statement, without those of the statements inside of it.
fn expressions(statement: &Node, kind: Kind) -> Vec<Rc<Node>> {
    let comprehension = [Kind::ListComp, Kind::SetComp, Kind::DictComp, Kind::GeneratorExp];
    nodes(
        statement,
        |node| !is_statement(node.kind),
        |node| node.kind == kind || kind == Kind::ListComp && comprehension.contains(&node.kind),
    )
}

/// The span of a call or an access, which starts at the name of the attribute if that is in another
/// line than what the attribute is of.
fn at_attribute(node: &Node, attribute: &Node) -> Option<Span> {
    let span = Span::from(node);
    if node.start.line == attribute.end.line {
        return Some(span);
    }
    let start = attribute.end.column?.checked_sub(attribute.field(1).as_str()?.len())?;
    Some(Span { start: Pos { line: attribute.end.line, column: Some(start) }, end: node.end })
}

/// Whether an import at the top of the program binds the name that `owner` is.
fn imports_name(tree: &Node, owner: &Node) -> bool {
    let Some(name) = owner.field(0).as_str().filter(|_| owner.kind == Kind::Name) else { return false };
    let outside = |node: &Node| !matches!(node.kind, Kind::FunctionDef | Kind::ClassDef);
    let binds = |alias: &Rc<Node>| {
        let bound = alias.field(1).as_str().or_else(|| alias.field(0).as_str()?.split('.').next());
        bound == Some(name)
    };
    nodes(tree, outside, |node| node.kind == Kind::Alias).iter().any(binds)
}

/// Whether the assignment to this target only stores variables.
fn stores_names(target: &Node) -> bool {
    match target.kind {
        Kind::Name => true,
        Kind::Starred => target.field(0).node().is_some_and(|inner| stores_names(inner)),
        _ => false,
    }
}

/// Whether the target only unpacks, once.
fn unpacks(target: &Node) -> bool {
    matches!(target.kind, Kind::Tuple | Kind::List)
        && target.field(0).items().iter().all(|item| item.node().is_some_and(|item| stores_names(item)))
}

/// What an exception says, and whether it came out of a function that the frame called.
struct Raised<'a> {
    exc: &'a ExcObj,
    below: Option<&'a str>,
}

impl Raised<'_> {
    fn is(&self, kinds: &[ExcKind]) -> bool {
        self.below.is_none() && kinds.contains(&self.exc.kind)
    }

    /// Whether it is about a missing name or attribute that is called this.
    fn misses(&self, kind: ExcKind, name: Option<&str>) -> bool {
        let missing = self.exc.attr("name");
        self.is(&[kind])
            && match (&missing, name) {
                (Some(Value::Str(missing)), Some(name)) => **missing == *name,
                (_, Some(name)) => self.exc.text().contains(&format!("'{name}'")),
                _ => false,
            }
    }

    /// The span of the instruction that failed in an expression.
    fn in_expression(&self, tree: &Node, node: &Node, expr: &Expr) -> Option<Span> {
        match node.kind {
            Kind::Call => {
                let function = node.field(0).node()?;
                let name = function.field(usize::from(function.kind == Kind::Attribute)).as_str();
                if function.kind == Kind::Name && self.misses(ExcKind::NameError, name) {
                    return Some(Span::from(&**function));
                }
                // The loop over the generator expression is inside of the function that has it.
                if self.below == Some("<genexpr>")
                    && matches!(name, Some("all" | "any" | "list" | "set" | "tuple"))
                    && function.kind == Kind::Name
                    && matches!(node.field(1).items(), [only] if only.of(Kind::GeneratorExp).is_some())
                {
                    return Some(Span::from(&**function));
                }
                if function.kind != Kind::Attribute {
                    let Expr::Call(_, args, _) = expr else { return None };
                    let unpacks = args.iter().any(|arg| matches!(arg, Arg::Star(_) | Arg::StarStar(_)));
                    return (!unpacks || self.below.is_some()).then(|| Span::from(node));
                }
                let owner = function.field(0).node()?;
                if self.misses(ExcKind::AttributeError, name) {
                    return at_attribute(function, function);
                }
                let (args, keywords) = (node.field(1).items(), node.field(2).items());
                let unpacks = args.iter().any(|arg| arg.of(Kind::Starred).is_some())
                    || keywords.iter().any(|keyword| keyword.node().is_some_and(|node| node.field(0).is_nothing()));
                let many = args.len().saturating_add(keywords.len()) > MANY;
                // Otherwise it is no call of a method for the compiler.
                if unpacks || many || imports_name(tree, owner) {
                    return Some(Span::from(node));
                }
                // `super` has its own ways.
                let is_super = owner.kind == Kind::Call
                    && owner.field(0).of(Kind::Name).is_some_and(|name| name.field(0).as_str() == Some("super"));
                at_attribute(node, function).filter(|place| !is_super || *place == Span::from(node))
            }
            Kind::Attribute => at_attribute(node, node),
            Kind::ListComp | Kind::SetComp | Kind::DictComp => {
                let [clause] = node.field(if node.kind == Kind::DictComp { 2 } else { 1 }).items() else { return None };
                self.below.and_then(|_| clause.node()?.field(1).node()).map(|iter| Span::from(&**iter))
            }
            Kind::GeneratorExp => None,
            _ => Some(Span::from(node)),
        }
    }

    /// The span of the instruction that failed in a statement, other than in its expressions.
    fn in_statement(&self, node: &Node) -> Option<Span> {
        let field = |index: usize| node.field(index).node();
        let place = match node.kind {
            Kind::Raise | Kind::Import | Kind::ImportFrom => return Some(node.into()),
            Kind::Assert | Kind::If | Kind::While => field(0)?,
            Kind::For => {
                let target = field(0)?;
                if self.is(&[ExcKind::ValueError, ExcKind::TypeError]) && self.exc.text().contains("unpack") {
                    Some(target).filter(|target| unpacks(target))?
                } else {
                    let simple = stores_names(target) || unpacks(target) || self.below.is_some();
                    field(1).filter(|_| simple)?
                }
            }
            Kind::With => {
                let [item] = node.field(0).items() else { return None };
                let item = item.node()?;
                let simple = item.field(1).node().is_none_or(|target| stores_names(target));
                item.field(0).node().filter(|_| simple || self.below.is_some())?
            }
            Kind::AugAssign => {
                let target = field(0)?;
                let accesses = [ExcKind::KeyError, ExcKind::IndexError, ExcKind::AttributeError, ExcKind::NameError];
                let accessor = |name: &str| ["item__", "attr__", "attribute__"].iter().any(|end| name.ends_with(end));
                match self.below {
                    Some(name) if accessor(name) => target,
                    Some(name) if !name.starts_with("__") => return None,
                    Some(_) => return Some(node.into()),
                    None if self.is(&accesses) || self.is(&[ExcKind::UnboundLocalError]) => target,
                    None if self.is(&[ExcKind::ZeroDivisionError]) => return Some(node.into()),
                    None if self.exc.text().starts_with("unsupported operand") => return Some(node.into()),
                    None => return (target.kind == Kind::Name).then(|| node.into()),
                }
            }
            Kind::Assign => {
                let [target] = node.field(0).items() else { return None };
                let target = target.node()?;
                if matches!(target.kind, Kind::Attribute) {
                    return at_attribute(target, target);
                }
                Some(target).filter(|target| target.kind == Kind::Subscript || unpacks(target))?
            }
            Kind::Delete => {
                let [target] = node.field(0).items() else { return None };
                let target = target.node()?;
                return if target.kind == Kind::Attribute {
                    at_attribute(target, target)
                } else {
                    Some((&**target).into())
                };
            }
            Kind::ClassDef if self.below.is_some() && node.field(4).items().is_empty() => return Some(node.into()),
            _ => return None,
        };
        Some(Span::from(&**place))
    }

    /// The only node in `tree` that can have failed in this line, for a frame of compiled code.
    fn only_candidate(&self, tree: &Node, line: u32) -> Option<Span> {
        let here = |kind| {
            let mut found = nodes(tree, |_| true, |node| node.kind == kind);
            found.retain(|node| node.start.line == line);
            found
        };
        let only = |found: Vec<Rc<Node>>| match found.as_slice() {
            [node] if node.end.line == line => Some(Span::from(&**node)),
            _ => None,
        };
        let calls = here(Kind::Call);
        if let Some(below) = self.below {
            let calls_it = |node: &Rc<Node>| {
                let function = node.field(0).node();
                function.and_then(|node| node.field(usize::from(node.kind == Kind::Attribute)).as_str()) == Some(below)
            };
            return only(calls.into_iter().filter(calls_it).collect());
        }
        if !calls.is_empty() || !here(Kind::AugAssign).is_empty() {
            return None;
        }
        let message = self.exc.text();
        let divides = |node: &Rc<Node>| matches!(node.field(1), Item::Mark(Kind::Div | Kind::FloorDiv | Kind::Mod));
        only(match self.exc.kind {
            ExcKind::KeyError | ExcKind::IndexError => here(Kind::Subscript),
            ExcKind::ZeroDivisionError => here(Kind::BinOp).into_iter().filter(divides).collect(),
            ExcKind::TypeError if message.starts_with("unsupported operand") => here(Kind::BinOp),
            _ => return None,
        })
    }
}

impl Tree {
    fn read(&self, source: &str) -> Option<&Node> {
        self.0.get_or_init(|| parse(source, false, Origin::File).ok()?.tree.ok()).as_deref()
    }
}

/// The node for what failed.
fn node(tree: &Node, failed: &Failed) -> Option<Rc<Node>> {
    let only = |mut nodes: Vec<Rc<Node>>, (index, count): (usize, usize)| {
        (nodes.len() == count && index < count).then(|| nodes.swap_remove(index))
    };
    let line = imports::place(failed.stmt.line).1;
    let starts = |node: &Node| is_statement(node.kind) && node.start.line == line;
    let statement = only(nodes(tree, |_| true, starts), failed.statement)?;
    match failed.expr {
        Some(expr) => only(expressions(&statement, kind(expr)?), failed.expression),
        None => Some(statement),
    }
}

impl Source<'_> {
    /// How `CPython` shows this frame of an exception, if that is certain.
    pub fn show(self, frame: Frame, exc: &ExcObj, tree: &Tree) -> Option<Shown> {
        let failed = frame.at.map(|at| Failed::find(self.module, at));
        if self.unseen && failed.as_ref().is_none_or(|failed| failed.as_ref().is_some_and(|failed| !spans(failed.stmt)))
        {
            return Some(Shown { line: frame.line, text: String::new() });
        }
        let raised = Raised { exc, below: frame.below };
        let span = match failed {
            Some(failed) => {
                let failed = failed?;
                let tree = tree.read(self.text)?;
                let node = node(tree, &failed)?;
                match failed.expr {
                    Some(expr) => raised.in_expression(tree, &node, expr)?,
                    None => raised.in_statement(&node)?,
                }
            }
            None => raised.only_candidate(tree.read(self.text)?, frame.line)?,
        };
        let text = if self.unseen { String::new() } else { marked(self.text, span)? };
        Some(Shown { line: span.start.line, text })
    }
}

// ------------------------------------------------------------------ marks

/// How many cells of a terminal the first characters of a line take, up to a byte.
fn width(line: &str, end: usize) -> Option<usize> {
    let simple = |c: char| matches!(c, ' '..='~' | '\u{a0}'..='\u{ac}' | '\u{ae}'..='\u{2ff}' | '\u{2010}'..='\u{2027}' | '\u{2030}'..='\u{205e}' | '\u{2190}'..='\u{2319}' | '\u{2500}'..='\u{25fc}');
    let shown = line.get(..end)?;
    shown.chars().all(simple).then(|| shown.chars().count())
}

/// The operator or the brackets in the segment of an expression, as lines from zero and columns.
fn anchors(segment: &str) -> Option<((usize, usize), (usize, usize))> {
    let wrapped = format!("(\n{segment}\n)");
    let tree = parse(&wrapped, false, Origin::File).ok()?.tree.ok()?;
    let [statement] = tree.field(0).items() else { return None };
    let expr = statement.of(Kind::Expr)?.field(0).node()?.clone();
    let lines: Vec<&str> = segment.lines().collect();
    let place = |pos: Pos| Some((usize::try_from(pos.line).ok()?.checked_sub(2)?, pos.column?));
    let from = |pos: Pos, stops: fn(char) -> bool| {
        let (mut line, mut column) = place(pos)?;
        loop {
            let rest = lines.get(line)?.get(column..)?;
            // The rest of a line behind a comment or a backslash does not count.
            let end = rest.find(['\\', '#']).unwrap_or(rest.len());
            if let Some(at) = rest.get(..end)?.find(stops) {
                return Some((line, column.checked_add(at)?));
            }
            (line, column) = (line.checked_add(1)?, 0);
        }
    };
    let first = expr.field(0).node()?;
    match expr.kind {
        Kind::BinOp => {
            let (line, column) = from(first.end, |c| !c.is_whitespace() && c != ')')?;
            let mut after = lines.get(line)?.get(column..)?.char_indices().skip(1);
            let next = after.next().filter(|(_, c)| !c.is_whitespace() && !matches!(c, '\\' | '#'));
            let right = place(expr.field(2).node()?.start)?;
            let second = next.map(|(at, _)| column.saturating_add(at)).filter(|at| right.0 > line || *at < right.1);
            Some(((line, column), (line, second.unwrap_or(column).checked_add(1)?)))
        }
        Kind::Subscript => Some((from(first.end, |c| c == '[')?, place(expr.end)?)),
        Kind::Call => Some((from(first.end, |c| c == '(')?, place(expr.end)?)),
        _ => None,
    }
}

/// Whether the lines are a statement such as `name = call()` or `return name()`, whose whole call
/// is in these columns.
fn is_plain_call(lines: &str, columns: &Range<usize>) -> bool {
    let call = || {
        let tree = parse(lines, false, Origin::File).ok()?.tree.ok()?;
        let statement = tree.field(0).items().first()?.node()?.clone();
        let call = match statement.kind {
            Kind::Return => statement.field(0).of(Kind::Call).filter(|call| call.field(0).of(Kind::Name).is_some()),
            Kind::Assign => {
                let [target] = statement.field(0).items() else { return None };
                target.of(Kind::Name).and_then(|_| statement.field(1).of(Kind::Call))
            }
            _ => None,
        }?;
        let whole = call.start.line == 1 && usize::try_from(call.end.line).ok()? == lines.lines().count();
        Some(whole && call.start.column == Some(columns.start) && call.end.column == Some(columns.end))
    };
    // It compares columns in bytes with some in characters.
    let ascii = |line: Option<&str>, end| line.and_then(|line| line.get(..end)).is_some_and(str::is_ascii);
    ascii(lines.lines().next(), columns.start) && ascii(lines.lines().last(), columns.end) && call().unwrap_or(false)
}

/// The lines of a span with the marks that `traceback.py` puts under them.
fn marked(source: &str, span: Span) -> Option<String> {
    let first = usize::try_from(span.start.line).ok()?.checked_sub(1)?;
    let count = usize::try_from(span.end.line.checked_sub(span.start.line)?).ok()?.checked_add(1)?;
    let original: Vec<&str> = source.lines().skip(first).take(count).map(str::trim_end).collect();
    let indent = original.iter().filter(|line| !line.is_empty()).map(|line| margin(line));
    let indent = indent.reduce(|a, b| if b.starts_with(a) { a } else { b })?;
    // Tabs and spaces in one block have no margin that is easy to tell.
    if original.iter().any(|line| !line.is_empty() && !line.starts_with(indent)) || original.len() != count {
        return None;
    }
    let lines: Vec<&str> = original.iter().map(|line| line.get(indent.len()..).unwrap_or_default()).collect();
    let (top, last) = (lines.first()?, lines.last()?);
    let start = span.start.column?.saturating_sub(indent.len());
    let end = span.end.column?.saturating_sub(indent.len());
    let all = lines.join("\n");
    let segment = all.get(start..all.len().checked_sub(last.len().checked_sub(end)?)?)?;
    let anchors = anchors(segment);
    let partial = anchors.is_some() || !top.get(..start)?.trim().is_empty() || !last.get(end..)?.trim().is_empty();
    let marks = partial && !is_plain_call(&all, &(start..end));
    // The operator is `^`, and what is around it `~`.
    let moved = |(line, column): (usize, usize)| (line, if line == 0 { column.saturating_add(start) } else { column });
    let anchors = anchors.map(|(left, right)| (moved(left), moved(right)));
    let shown = |line: usize| {
        let near = |place: (usize, usize)| place.0.abs_diff(line) <= 1;
        line == 0 || line.saturating_add(1) == count || anchors.is_some_and(|(left, right)| near(left) || near(right))
    };
    let mut out = String::new();
    let mut before = None;
    for (index, line) in lines.iter().enumerate() {
        let skipped = before.map_or(0, |before: usize| index.saturating_sub(before).saturating_sub(1));
        let next = index.saturating_add(1);
        // A single line in between is shown as well.
        if !shown(index) && (skipped > 0 || !shown(next)) {
            continue;
        }
        if skipped > 0 {
            let _ = writeln!(out, "    ...<{skipped} lines>...");
        }
        before = Some(index);
        let _ = writeln!(out, "    {line}");
        if marks {
            let from = margin(line).len().max(if index == 0 { start } else { 0 });
            let to = if next == count { end } else { line.len() };
            let mark = |at: usize| match anchors {
                Some((left, right)) if (index, at) >= left && (index, at) < right => '^',
                Some(_) => '~',
                None => '^',
            };
            width(line, line.len())?;
            let cells = line.char_indices().take_while(|(at, _)| *at < to);
            let cells: String = cells.map(|(at, _)| if at < from { ' ' } else { mark(at) }).collect();
            let _ = writeln!(out, "    {cells}");
        }
    }
    Some(out)
}

/// The white space that a line starts with.
fn margin(line: &str) -> &str {
    line.get(..line.len().saturating_sub(line.trim_start().len())).unwrap_or_default()
}
