//! Resolve every name to a frame slot, closure cell or module global, following
//! Python's scoping rules. Also gathers imports and attribute names for static checks.

use super::ast::*;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub struct Resolved {
    pub globals: Vec<Rc<str>>,
    pub imports: Vec<Import>,
    pub attrs: HashSet<Rc<str>>,
    /// Attribute names the program itself defines (assigned attributes, class members).
    pub user_attrs: HashSet<Rc<str>>,
    /// Whether the program defines classes (attribute access is then checked at runtime).
    pub has_classes: bool,
    /// Names read somewhere but never bound in the module.
    pub unbound: Vec<Rc<str>>,
}

pub struct Import {
    pub module: Rc<str>,
    pub member: Option<Rc<str>>,
}

struct Scope<'a> {
    names: HashMap<Rc<str>, u32>,
    info: &'a ScopeInfo,
    free: HashMap<Rc<str>, u32>,
    globals: HashSet<Rc<str>>,
    nonlocals: HashSet<Rc<str>>,
    is_comp: bool,
    is_class: bool,
}

struct Resolver<'a> {
    scopes: Vec<Scope<'a>>,
    globals: HashMap<Rc<str>, u32>,
    global_order: Vec<Rc<str>>,
    module_bound: HashSet<Rc<str>>,
    imports: Vec<Import>,
    attrs: HashSet<Rc<str>>,
    user_attrs: HashSet<Rc<str>>,
    has_classes: bool,
    loads: Vec<Rc<str>>,
    loop_depth: usize,
}

pub fn resolve(module: &Module) -> Result<Resolved, String> {
    let mut module_bound = HashSet::new();
    collect_bindings(&module.body, &mut module_bound, &mut HashSet::new(), &mut HashSet::new())?;
    for name in ["__name__", "__file__", "__doc__"] {
        module_bound.insert(Rc::from(name));
    }
    let mut resolver = Resolver {
        scopes: Vec::new(),
        globals: HashMap::new(),
        global_order: Vec::new(),
        module_bound,
        imports: Vec::new(),
        attrs: HashSet::new(),
        user_attrs: HashSet::new(),
        has_classes: false,
        loads: Vec::new(),
        loop_depth: 0,
    };
    for name in ["__name__", "__file__", "__doc__"] {
        resolver.global(&Rc::from(name));
    }
    resolver.block(&module.body)?;
    let unbound = resolver
        .loads
        .iter()
        .filter(|name| {
            !resolver.module_bound.contains(*name) && !super::builtins::is_builtin_name(name)
        })
        .cloned()
        .collect();
    Ok(Resolved {
        globals: resolver.global_order,
        imports: resolver.imports,
        attrs: resolver.attrs,
        user_attrs: resolver.user_attrs,
        has_classes: resolver.has_classes,
        unbound,
    })
}

fn collect_bindings(
    body: &[Stmt],
    out: &mut HashSet<Rc<str>>,
    globals: &mut HashSet<Rc<str>>,
    nonlocals: &mut HashSet<Rc<str>>,
) -> Result<(), String> {
    for stmt in body {
        match &stmt.kind {
            StmtKind::Expr(e) => walrus_bindings(e, out)?,
            StmtKind::Assign(targets, value) => {
                for t in targets {
                    target_bindings(t, out);
                }
                walrus_bindings(value, out)?;
            }
            StmtKind::AugAssign(t, _, value) => {
                target_bindings(t, out);
                walrus_bindings(value, out)?;
            }
            StmtKind::AnnAssign(t, value, _) => {
                target_bindings(t, out);
                if let Some(v) = value {
                    walrus_bindings(v, out)?;
                }
            }
            StmtKind::If(cond, a, b) | StmtKind::While(cond, a, b) => {
                walrus_bindings(cond, out)?;
                collect_bindings(a, out, globals, nonlocals)?;
                collect_bindings(b, out, globals, nonlocals)?;
            }
            StmtKind::For(t, iter, a, b) => {
                target_bindings(t, out);
                walrus_bindings(iter, out)?;
                collect_bindings(a, out, globals, nonlocals)?;
                collect_bindings(b, out, globals, nonlocals)?;
            }
            StmtKind::Try {
                body,
                handlers,
                orelse,
                finally,
            } => {
                collect_bindings(body, out, globals, nonlocals)?;
                for h in handlers {
                    if let Some(n) = &h.name {
                        out.insert(n.id.clone());
                    }
                    collect_bindings(&h.body, out, globals, nonlocals)?;
                }
                collect_bindings(orelse, out, globals, nonlocals)?;
                collect_bindings(finally, out, globals, nonlocals)?;
            }
            StmtKind::With(items, body) => {
                for (ctx, t) in items {
                    walrus_bindings(ctx, out)?;
                    if let Some(t) = t {
                        target_bindings(t, out);
                    }
                }
                collect_bindings(body, out, globals, nonlocals)?;
            }
            StmtKind::Def(name, _, decorators) => {
                for d in decorators {
                    walrus_bindings(d, out)?;
                }
                out.insert(name.id.clone());
            }
            StmtKind::Class(name, _) => {
                out.insert(name.id.clone());
            }
            StmtKind::Import(names) => {
                for (_, bound, _) in names {
                    out.insert(bound.id.clone());
                }
            }
            StmtKind::ImportFrom(_, names) => {
                for (_, bound) in names {
                    out.insert(bound.id.clone());
                }
            }
            StmtKind::Global(names) => globals.extend(names.iter().cloned()),
            StmtKind::Nonlocal(names) => nonlocals.extend(names.iter().cloned()),
            StmtKind::Del(targets) => {
                for t in targets {
                    target_bindings(t, out);
                }
            }
            StmtKind::Return(Some(e)) | StmtKind::Raise(Some(e), _) => walrus_bindings(e, out)?,
            StmtKind::Assert(e, _) => walrus_bindings(e, out)?,
            _ => {}
        }
    }
    Ok(())
}

fn target_bindings(target: &Expr, out: &mut HashSet<Rc<str>>) {
    match target {
        Expr::Name(n) => {
            out.insert(n.id.clone());
        }
        Expr::Tuple(items) | Expr::List(items) => {
            for item in items {
                target_bindings(item, out);
            }
        }
        Expr::Starred(inner) => target_bindings(inner, out),
        _ => {}
    }
}

/// Walrus targets bind in the enclosing function scope.
fn walrus_bindings(expr: &Expr, out: &mut HashSet<Rc<str>>) -> Result<(), String> {
    let mut result = Ok(());
    visit_expr(expr, &mut |e| {
        if let Expr::Walrus(name, _) = e {
            out.insert(name.id.clone());
        }
        if let Expr::Comp(comp) = e {
            let mut found = false;
            visit_comp_inner(comp, &mut |inner| {
                if matches!(inner, Expr::Walrus(..)) {
                    found = true;
                }
            });
            if found {
                result = Err("assignment expressions inside comprehensions are unsupported".into());
            }
        }
    });
    result
}

/// Visit an expression tree without descending into nested scopes' bodies.
fn visit_expr(expr: &Expr, f: &mut dyn FnMut(&Expr)) {
    f(expr);
    match expr {
        Expr::Const(_) | Expr::Name(_) => {}
        Expr::Attr(e, _) | Expr::Starred(e) | Expr::Unary(_, e) | Expr::Walrus(_, e) => visit_expr(e, f),
        Expr::Sub(a, b) | Expr::Bin(_, a, b) | Expr::And(a, b) | Expr::Or(a, b) => {
            visit_expr(a, f);
            visit_expr(b, f);
        }
        Expr::Slice(a, b, c) => {
            for e in [a, b, c].into_iter().flatten() {
                visit_expr(e, f);
            }
        }
        Expr::Call(func, args) => {
            visit_expr(func, f);
            for arg in args {
                match arg {
                    Arg::Pos(e) | Arg::Star(e) | Arg::Kw(_, e) | Arg::StarStar(e) => visit_expr(e, f),
                }
            }
        }
        Expr::Compare(first, rest) => {
            visit_expr(first, f);
            for (_, e) in rest {
                visit_expr(e, f);
            }
        }
        Expr::IfExp(a, b, c) => {
            visit_expr(a, f);
            visit_expr(b, f);
            visit_expr(c, f);
        }
        Expr::Lambda(def) => {
            for p in &def.params {
                if let Some(d) = &p.default {
                    visit_expr(d, f);
                }
            }
        }
        Expr::Tuple(items) | Expr::List(items) | Expr::Set(items) => {
            for e in items {
                visit_expr(e, f);
            }
        }
        Expr::Dict(items) => {
            for (k, v) in items {
                if let Some(k) = k {
                    visit_expr(k, f);
                }
                visit_expr(v, f);
            }
        }
        Expr::Comp(comp) => visit_expr(&comp.fors[0].iter, f),
        Expr::FStr(parts) => visit_fparts(parts, f),
    }
}

fn visit_fparts(parts: &[FPart], f: &mut dyn FnMut(&Expr)) {
    for part in parts {
        if let FPart::Field { expr, spec, .. } = part {
            visit_expr(expr, f);
            if let Some(spec) = spec {
                visit_fparts(spec, f);
            }
        }
    }
}

fn visit_comp_inner(comp: &Comp, f: &mut dyn FnMut(&Expr)) {
    visit_expr(&comp.elt, f);
    if let Some(v) = &comp.value {
        visit_expr(v, f);
    }
    for (i, clause) in comp.fors.iter().enumerate() {
        if i > 0 {
            visit_expr(&clause.iter, f);
        }
        for cond in &clause.ifs {
            visit_expr(cond, f);
        }
    }
}

impl<'a> Resolver<'a> {
    fn global(&mut self, name: &Rc<str>) -> Var {
        if let Some(slot) = self.globals.get(name) {
            return Var::Global(*slot);
        }
        let slot = self.global_order.len() as u32;
        self.globals.insert(name.clone(), slot);
        self.global_order.push(name.clone());
        Var::Global(slot)
    }

    fn lookup(&mut self, name: &Rc<str>) -> Var {
        let Some(current) = self.scopes.len().checked_sub(1) else {
            return self.global(name);
        };
        let scope = &self.scopes[current];
        if scope.globals.contains(name) {
            return self.global(name);
        }
        if !scope.nonlocals.contains(name)
            && let Some(slot) = scope.names.get(name)
        {
            return Var::Local(*slot);
        }
        if let Some(index) = scope.free.get(name) {
            return Var::Free(*index);
        }
        // Search enclosing function scopes.
        let mut found = None;
        for j in (0..current).rev() {
            let outer = &self.scopes[j];
            if outer.is_class {
                continue;
            }
            if outer.globals.contains(name) {
                break;
            }
            if !outer.nonlocals.contains(name) && outer.names.contains_key(name) {
                found = Some(j);
                break;
            }
        }
        let Some(j) = found else {
            return self.global(name);
        };
        let slot = self.scopes[j].names[name];
        {
            let mut cells = self.scopes[j].info.cells.borrow_mut();
            if !cells.contains(&slot) {
                cells.push(slot);
            }
        }
        let mut source = Var::Local(slot);
        for k in j + 1..=current {
            let scope = &mut self.scopes[k];
            if let Some(index) = scope.free.get(name) {
                source = Var::Free(*index);
                continue;
            }
            let mut captures = scope.info.captures.borrow_mut();
            let index = captures.len() as u32;
            captures.push(source);
            scope.free.insert(name.clone(), index);
            source = Var::Free(index);
        }
        source
    }

    fn bind_name(&mut self, name: &Name) {
        let var = self.lookup(&name.id);
        name.var.set(var);
    }

    fn load_name(&mut self, name: &Name) {
        let var = self.lookup(&name.id);
        if matches!(var, Var::Global(_)) {
            self.loads.push(name.id.clone());
        }
        name.var.set(var);
    }

    fn push_scope(&mut self, info: &'a ScopeInfo, names: Vec<Rc<str>>, globals: HashSet<Rc<str>>, nonlocals: HashSet<Rc<str>>, is_comp: bool) -> Result<(), String> {
        self.push_scope_kind(info, names, globals, nonlocals, is_comp, false)
    }

    #[allow(clippy::too_many_arguments)]
    fn push_scope_kind(&mut self, info: &'a ScopeInfo, names: Vec<Rc<str>>, globals: HashSet<Rc<str>>, nonlocals: HashSet<Rc<str>>, is_comp: bool, is_class: bool) -> Result<(), String> {
        let mut map = HashMap::new();
        for name in names {
            if globals.contains(&name) || nonlocals.contains(&name) {
                continue;
            }
            let next = map.len() as u32;
            map.entry(name).or_insert(next);
        }
        if !nonlocals.is_empty() {
            for name in &nonlocals {
                let exists = self.scopes.iter().any(|s| s.names.contains_key(name));
                if !exists {
                    return Err(format!("no binding for nonlocal '{name}' found"));
                }
            }
        }
        for name in &globals {
            self.global(name);
            self.module_bound.insert(name.clone());
        }
        info.slots.set(map.len() as u32);
        self.scopes.push(Scope {
            names: map,
            info,
            free: HashMap::new(),
            globals,
            nonlocals,
            is_comp,
            is_class,
        });
        Ok(())
    }

    fn class(&mut self, def: &'a ClassDef) -> Result<(), String> {
        self.has_classes = true;
        for b in &def.bases {
            self.expr(b)?;
        }
        for (_, k) in &def.keywords {
            self.expr(k)?;
        }
        def.nested.set(!self.scopes.is_empty());
        let mut bound = HashSet::new();
        let mut globals = HashSet::new();
        let mut nonlocals = HashSet::new();
        collect_bindings(&def.body, &mut bound, &mut globals, &mut nonlocals)?;
        let mut names: Vec<Rc<str>> = bound.into_iter().collect();
        names.sort();
        self.user_attrs.extend(names.iter().cloned());
        self.push_scope_kind(&def.scope, names, globals, nonlocals, false, true)?;
        let saved = self.loop_depth;
        self.loop_depth = 0;
        self.block(&def.body)?;
        self.loop_depth = saved;
        let scope = self.scopes.pop().unwrap();
        let mut slot_names = vec![Rc::<str>::from(""); scope.names.len()];
        for (name, slot) in &scope.names {
            slot_names[*slot as usize] = name.clone();
        }
        *def.slot_names.borrow_mut() = slot_names;
        scope.info.slots.set(scope.names.len() as u32);
        Ok(())
    }

    fn function(&mut self, def: &'a FuncDef) -> Result<(), String> {
        for p in &def.params {
            if let Some(d) = &p.default {
                self.expr(d)?;
            }
        }
        let mut names: Vec<Rc<str>> = def.params.iter().map(|p| p.name.id.clone()).collect();
        if let Some(v) = &def.vararg {
            names.push(v.id.clone());
        }
        if let Some(k) = &def.kwarg {
            names.push(k.id.clone());
        }
        let mut bound = HashSet::new();
        let mut globals = HashSet::new();
        let mut nonlocals = HashSet::new();
        collect_bindings(&def.body, &mut bound, &mut globals, &mut nonlocals)?;
        let mut bound: Vec<_> = bound.into_iter().filter(|n| !names.contains(n)).collect();
        bound.sort();
        names.extend(bound);
        self.push_scope(&def.scope, names, globals, nonlocals, false)?;
        for p in &def.params {
            self.bind_name(&p.name);
        }
        if let Some(v) = &def.vararg {
            self.bind_name(v);
        }
        if let Some(k) = &def.kwarg {
            self.bind_name(k);
        }
        let saved = self.loop_depth;
        self.loop_depth = 0;
        self.block(&def.body)?;
        self.loop_depth = saved;
        let scope = self.scopes.pop().unwrap();
        scope.info.slots.set(scope.names.len() as u32);
        Ok(())
    }

    fn block(&mut self, body: &'a [Stmt]) -> Result<(), String> {
        for stmt in body {
            self.stmt(stmt)?;
        }
        Ok(())
    }

    fn stmt(&mut self, stmt: &'a Stmt) -> Result<(), String> {
        let line = stmt.line;
        let in_function = self.scopes.iter().rev().find(|s| !s.is_comp).is_some_and(|s| !s.is_class);
        match &stmt.kind {
            StmtKind::Expr(e) => self.expr(e)?,
            StmtKind::Assign(targets, value) => {
                self.expr(value)?;
                for t in targets {
                    self.target(t)?;
                }
            }
            StmtKind::AugAssign(t, _, value) => {
                self.expr(value)?;
                match t {
                    Expr::Name(n) => {
                        self.load_name(n);
                    }
                    other => self.expr(other)?,
                }
            }
            StmtKind::AnnAssign(t, value, _) => {
                if let Some(v) = value {
                    self.expr(v)?;
                    self.target(t)?;
                } else if !matches!(t, Expr::Name(_)) {
                    self.expr(t)?;
                }
            }
            StmtKind::If(cond, a, b) => {
                self.expr(cond)?;
                self.block(a)?;
                self.block(b)?;
            }
            StmtKind::While(cond, a, b) => {
                self.expr(cond)?;
                self.loop_depth += 1;
                self.block(a)?;
                self.loop_depth -= 1;
                self.block(b)?;
            }
            StmtKind::For(t, iter, a, b) => {
                self.expr(iter)?;
                self.target(t)?;
                self.loop_depth += 1;
                self.block(a)?;
                self.loop_depth -= 1;
                self.block(b)?;
            }
            StmtKind::Break | StmtKind::Continue => {
                if self.loop_depth == 0 {
                    return Err(format!("line {line}: 'break' or 'continue' outside loop"));
                }
            }
            StmtKind::Pass | StmtKind::Global(_) => {}
            StmtKind::Nonlocal(_) => {
                if !in_function {
                    return Err("nonlocal declaration not allowed at module level".into());
                }
            }
            StmtKind::Return(value) => {
                if !in_function {
                    return Err(format!("line {line}: 'return' outside function"));
                }
                if let Some(v) = value {
                    self.expr(v)?;
                }
            }
            StmtKind::Raise(exc, cause) => {
                if let Some(e) = exc {
                    self.expr(e)?;
                }
                if let Some(c) = cause {
                    self.expr(c)?;
                }
            }
            StmtKind::Try {
                body,
                handlers,
                orelse,
                finally,
            } => {
                self.block(body)?;
                for h in handlers {
                    if let Some(k) = &h.kind {
                        self.expr(k)?;
                    }
                    if let Some(n) = &h.name {
                        self.bind_name(n);
                    }
                    self.block(&h.body)?;
                }
                self.block(orelse)?;
                self.block(finally)?;
            }
            StmtKind::With(items, body) => {
                for (ctx, t) in items {
                    self.expr(ctx)?;
                    if let Some(t) = t {
                        self.target(t)?;
                    }
                }
                self.block(body)?;
            }
            StmtKind::Def(name, def, decorators) => {
                for d in decorators {
                    self.expr(d)?;
                }
                self.function(def)?;
                self.bind_name(name);
            }
            StmtKind::Class(name, def) => {
                for d in &def.decorators {
                    self.expr(d)?;
                }
                self.class(def)?;
                self.bind_name(name);
            }
            StmtKind::Import(names) => {
                for (module, bound, _) in names {
                    self.imports.push(Import { module: module.clone(), member: None });
                    self.bind_name(bound);
                }
            }
            StmtKind::ImportFrom(module, names) => {
                for (attr, bound) in names {
                    self.imports.push(Import { module: module.clone(), member: Some(attr.clone()) });
                    self.bind_name(bound);
                }
            }
            StmtKind::Del(targets) => {
                for t in targets {
                    self.target(t)?;
                }
            }
            StmtKind::Assert(test, msg) => {
                self.expr(test)?;
                if let Some(m) = msg {
                    self.expr(m)?;
                }
            }
        }
        Ok(())
    }

    fn target(&mut self, target: &'a Expr) -> Result<(), String> {
        match target {
            Expr::Name(n) => {
                self.bind_name(n);
                Ok(())
            }
            Expr::Tuple(items) | Expr::List(items) => {
                for item in items {
                    self.target(item)?;
                }
                Ok(())
            }
            Expr::Starred(inner) => self.target(inner),
            Expr::Attr(obj, attr) => {
                self.attrs.insert(attr.clone());
                self.user_attrs.insert(attr.clone());
                self.expr(obj)
            }
            Expr::Sub(obj, index) => {
                self.expr(obj)?;
                self.expr(index)
            }
            _ => Err("invalid assignment target".into()),
        }
    }

    fn expr(&mut self, expr: &'a Expr) -> Result<(), String> {
        match expr {
            Expr::Const(_) => {}
            Expr::Name(n) => self.load_name(n),
            Expr::Attr(e, attr) => {
                self.attrs.insert(attr.clone());
                self.expr(e)?;
            }
            Expr::Starred(e) | Expr::Unary(_, e) => self.expr(e)?,
            Expr::Walrus(name, value) => {
                self.expr(value)?;
                self.bind_name(name);
            }
            Expr::Sub(a, b) | Expr::Bin(_, a, b) | Expr::And(a, b) | Expr::Or(a, b) => {
                self.expr(a)?;
                self.expr(b)?;
            }
            Expr::Slice(a, b, c) => {
                for e in [a, b, c].into_iter().flatten() {
                    self.expr(e)?;
                }
            }
            Expr::Call(func, args) => {
                self.expr(func)?;
                for arg in args {
                    match arg {
                        Arg::Pos(e) | Arg::Star(e) | Arg::Kw(_, e) | Arg::StarStar(e) => self.expr(e)?,
                    }
                }
            }
            Expr::Compare(first, rest) => {
                self.expr(first)?;
                for (_, e) in rest {
                    self.expr(e)?;
                }
            }
            Expr::IfExp(a, b, c) => {
                self.expr(a)?;
                self.expr(b)?;
                self.expr(c)?;
            }
            Expr::Lambda(def) => self.function(def)?,
            Expr::Tuple(items) | Expr::List(items) | Expr::Set(items) => {
                for e in items {
                    self.expr(e)?;
                }
            }
            Expr::Dict(items) => {
                for (k, v) in items {
                    if let Some(k) = k {
                        self.expr(k)?;
                    }
                    self.expr(v)?;
                }
            }
            Expr::Comp(comp) => self.comprehension(comp)?,
            Expr::FStr(parts) => self.fparts(parts)?,
        }
        Ok(())
    }

    fn fparts(&mut self, parts: &'a [FPart]) -> Result<(), String> {
        for part in parts {
            if let FPart::Field { expr, spec, .. } = part {
                self.expr(expr)?;
                if let Some(spec) = spec {
                    self.fparts(spec)?;
                }
            }
        }
        Ok(())
    }

    fn comprehension(&mut self, comp: &'a Comp) -> Result<(), String> {
        self.expr(&comp.fors[0].iter)?;
        let mut bound = HashSet::new();
        for clause in &comp.fors {
            target_bindings(&clause.target, &mut bound);
        }
        let mut names: Vec<_> = bound.into_iter().collect();
        names.sort();
        self.push_scope(&comp.scope, names, HashSet::new(), HashSet::new(), true)?;
        for (i, clause) in comp.fors.iter().enumerate() {
            if i > 0 {
                self.expr(&clause.iter)?;
            }
            self.target(&clause.target)?;
            for cond in &clause.ifs {
                self.expr(cond)?;
            }
        }
        self.expr(&comp.elt)?;
        if let Some(v) = &comp.value {
            self.expr(v)?;
        }
        self.scopes.pop();
        Ok(())
    }
}
