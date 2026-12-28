//! Runs a method call on a copy of what it's called on when the call could run code that reads the read-only variable
//! the call's chain starts from.
//!
//! Rhai locks a shared value for the whole `.` and `[]` chain that starts from a variable holding it, method calls
//! included, and a closure that captures a variable makes the variable's value shared, if it isn't already, as the
//! site's `data` is. So `data.team.tags.map(|t| data.team.lead + t)` holds `data` locked while `map` runs the closure,
//! whose read of `data` waits for the lock, then fails with "Data race detected". Rhai does the same with any
//! variable, `page` and a variable of the script's own included. A read-only variable, such as `page`, `site`, `data`
//! or a generated page's `item`, can't be changed by the call, so the call can run on a copy of what it's called on,
//! `data.team.tags` here, as `let tags = data.team.tags; tags.map(...)` would, and `data` stays unlocked.
//!
//! Only a call with an argument that could hold the variable's value is rewritten: one that names the variable,
//! as a closure capturing it does, or names a variable that could have been given the value. A call such as
//! `data.tags.contains(item.tag)` or `data.posts.filter(|p| p.tag == item.tag)` runs as written and copies nothing.
//!
//! The rewrite reaches the code an AST runs itself, not the bodies of its closures and functions, which Rhai's API
//! gives no way to replace: a closure that makes such a call on a variable it captured still fails.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use rhai::{AST, ASTFlags, ASTNode, BinaryExpr, Dynamic, Expr, Scope, Stmt, StmtBlock};

/// `ast` rewritten to run in `scope`, as the module says, or `None` when it has no call to rewrite.
pub(crate) fn for_scope(ast: &AST, scope: &Scope) -> Option<AST> {
    rewrite(ast, &|name| {
        scope.get(name).is_some_and(Dynamic::is_read_only)
    })
}

/// `ast` rewritten to run in a scope where `roots` are read-only, as the module says, or `None` when it has no call
/// to rewrite.
pub(crate) fn for_roots(ast: &AST, roots: &[&str]) -> Option<AST> {
    rewrite(ast, &|name| roots.contains(&name))
}

/// Whether `ast`'s own code, not its functions', calls a method with an argument that isn't a constant, as a call to
/// rewrite does. Most code has none, so this looks without building anything.
fn has_method_arguments(ast: &AST) -> bool {
    fn stmt(s: &Stmt) -> bool {
        match s {
            Stmt::Var(var, ..) => expr(&var.1),
            Stmt::If(flow, ..)
            | Stmt::While(flow, ..)
            | Stmt::Do(flow, ..)
            | Stmt::TryCatch(flow, ..) => {
                expr(&flow.expr) || flow.body.iter().any(stmt) || flow.branch.iter().any(stmt)
            }
            Stmt::Switch(switch, ..) => {
                expr(&switch.0)
                    || switch
                        .1
                        .expressions
                        .iter()
                        .any(|case| expr(&case.lhs) || expr(&case.rhs))
            }
            Stmt::For(each, ..) => expr(&each.2.expr) || each.2.body.iter().any(stmt),
            Stmt::Assignment(assignment) => expr(&assignment.1.rhs),
            Stmt::FnCall(call, _) => call.args.iter().any(expr),
            Stmt::Block(block) => block.iter().any(stmt),
            Stmt::Expr(e) => expr(e),
            Stmt::BreakLoop(Some(e), ..) | Stmt::Return(Some(e), ..) => expr(e),
            _ => false,
        }
    }
    fn expr(e: &Expr) -> bool {
        match e {
            Expr::MethodCall(call, _) => {
                call.args.iter().any(|arg| !arg.is_constant()) || call.args.iter().any(expr)
            }
            Expr::Dot(chain, ..) | Expr::Index(chain, ..) => expr(&chain.lhs) || expr(&chain.rhs),
            Expr::Stmt(block) => block.iter().any(stmt),
            Expr::FnCall(call, _) => call.args.iter().any(expr),
            Expr::InterpolatedString(items, _) | Expr::Array(items, _) => items.iter().any(expr),
            Expr::Map(map, _) => map.0.iter().any(|(_, value)| expr(value)),
            Expr::And(items, _) | Expr::Or(items, _) | Expr::Coalesce(items, _) => {
                items.iter().any(expr)
            }
            _ => false,
        }
    }
    ast.statements().iter().any(stmt)
}

/// `ast` with its calls rewritten for the variables `read_only` names, or `None` when none needs it. `ast`'s own code
/// is all that's followed: code from elsewhere can't give a variable a read-only one's value in a way that matters
/// here, since a closure runs only in the AST that made it, so one that captured the value elsewhere can't be called,
/// and a container holding the value can be read through while the value is locked.
fn rewrite(ast: &AST, read_only: &dyn Fn(&str) -> bool) -> Option<AST> {
    if !has_method_arguments(ast) {
        return None;
    }
    let code = Code::new(read_only, ast.statements().iter().collect());
    let mut statements = ast.statements().to_vec();
    let mut changed = false;
    for stmt in &mut statements {
        changed |= code.stmt(stmt);
    }
    changed.then(|| {
        let mut rewritten = AST::new(statements, ast.shared_lib().clone());
        if let Some(source) = ast.source() {
            rewritten.set_source(source);
        }
        rewritten
    })
}

/// The code of one body, and what it knows of its variables.
struct Code<'a> {
    /// Whether a variable the code doesn't declare holds a read-only value.
    read_only: &'a dyn Fn(&str) -> bool,
    statements: Vec<&'a Stmt>,
    /// The variables the code declares.
    declared: HashSet<String>,
    /// For each read-only variable asked about, the variables the code declares that could be given its value.
    held: RefCell<HashMap<String, Rc<HashSet<String>>>>,
}

impl<'a> Code<'a> {
    fn new(read_only: &'a dyn Fn(&str) -> bool, statements: Vec<&'a Stmt>) -> Self {
        Self {
            read_only,
            declared: declared_in(&statements),
            statements,
            held: RefCell::default(),
        }
    }

    /// Whether `name` is a read-only variable from outside the code, which a chain can be rewritten for.
    fn is_root(&self, name: &str) -> bool {
        !self.declared.contains(name) && (self.read_only)(name)
    }

    /// What follows the value of the read-only variable `root` through the code.
    fn following(&self, root: &str) -> Following<'_, 'a> {
        if let Some(held) = self.held.borrow().get(root) {
            return Following {
                code: self,
                root: root.to_string(),
                held: held.clone(),
            };
        }
        let held = Rc::new(self.held_in(root));
        self.held
            .borrow_mut()
            .insert(root.to_string(), held.clone());
        Following {
            code: self,
            root: root.to_string(),
            held,
        }
    }

    /// The variables the code declares that it could give `root`'s value: by setting one to a value holding it, or
    /// passing it to a function or method that could store it in one.
    fn held_in(&self, root: &str) -> HashSet<String> {
        let mut held = Rc::new(HashSet::new());
        loop {
            let following = Following {
                code: self,
                root: root.to_string(),
                held: held.clone(),
            };
            let mut more = (*held).clone();
            let mut note = |name: &str, from: &Expr| {
                if self.declared.contains(name) && !more.contains(name) && following.escapes(from) {
                    more.insert(name.to_string());
                }
            };
            for stmt in &self.statements {
                stmt.walk(&mut Vec::new(), &mut |path: &[ASTNode]| {
                    match path.last() {
                        Some(ASTNode::Stmt(Stmt::Var(var, ..))) => note(&var.0.name, &var.1),
                        Some(ASTNode::Stmt(Stmt::For(each, ..))) => {
                            note(&each.0.name, &each.2.expr)
                        }
                        Some(ASTNode::Stmt(Stmt::Assignment(assignment))) => {
                            if let Some(name) = variable_at_root(&assignment.1.lhs) {
                                note(name, &assignment.1.rhs);
                            }
                        }
                        Some(
                            ASTNode::Expr(Expr::FnCall(call, _))
                            | ASTNode::Stmt(Stmt::FnCall(call, _)),
                        ) => {
                            for arg in &call.args {
                                if let Some(name) = variable_name(arg) {
                                    for from in &call.args {
                                        note(name, from);
                                    }
                                }
                            }
                        }
                        Some(ASTNode::Expr(chain @ (Expr::Dot(..) | Expr::Index(..)))) => {
                            let (first, steps) = links(chain);
                            if let Some(name) = variable_name(first) {
                                for arg in steps.iter().flat_map(|step| method_args(step.expr)) {
                                    note(name, arg);
                                }
                            }
                        }
                        _ => (),
                    }
                    true
                });
            }
            if more.len() == held.len() {
                return more;
            }
            held = Rc::new(more);
        }
    }

    /// Rewrites the calls in `stmt`, returning whether it changed any.
    fn stmt(&self, stmt: &mut Stmt) -> bool {
        match stmt {
            Stmt::Var(var, ..) => self.expr(&mut var.1),
            Stmt::If(flow, ..)
            | Stmt::While(flow, ..)
            | Stmt::Do(flow, ..)
            | Stmt::TryCatch(flow, ..) => {
                let expr = self.expr(&mut flow.expr);
                self.block(&mut flow.body) | self.block(&mut flow.branch) | expr
            }
            Stmt::Switch(switch, ..) => {
                let (expr, cases) = &mut **switch;
                let mut changed = self.expr(expr);
                for case in &mut cases.expressions {
                    changed |= self.expr(&mut case.lhs) | self.expr(&mut case.rhs);
                }
                changed
            }
            Stmt::For(each, ..) => self.expr(&mut each.2.expr) | self.block(&mut each.2.body),
            // What's assigned into is a variable or a chain of reads, never a call.
            Stmt::Assignment(assignment) => self.expr(&mut assignment.1.rhs),
            Stmt::FnCall(call, _) => self.args(&mut call.args),
            Stmt::Block(block) => self.block(block),
            Stmt::Expr(expr) => self.expr(expr),
            Stmt::BreakLoop(Some(expr), ..) | Stmt::Return(Some(expr), ..) => self.expr(expr),
            Stmt::Import(import, _) => self.expr(&mut import.0),
            _ => false,
        }
    }

    fn block(&self, block: &mut StmtBlock) -> bool {
        let mut changed = false;
        for stmt in block.statements_mut().iter_mut() {
            changed |= self.stmt(stmt);
        }
        changed
    }

    fn args<'e>(&self, args: impl IntoIterator<Item = &'e mut Expr>) -> bool {
        let mut changed = false;
        for arg in args {
            changed |= self.expr(arg);
        }
        changed
    }

    /// Rewrites the calls in `expr`, returning whether it changed any.
    fn expr(&self, expr: &mut Expr) -> bool {
        match expr {
            Expr::Dot(..) | Expr::Index(..) => self.chain(expr),
            Expr::Stmt(block) => self.block(block),
            Expr::FnCall(call, _) | Expr::MethodCall(call, _) => self.args(&mut call.args),
            Expr::InterpolatedString(items, _) | Expr::Array(items, _) => {
                self.args(items.iter_mut())
            }
            Expr::Map(map, _) => self.args(map.0.iter_mut().map(|(_, value)| value)),
            Expr::And(items, _) | Expr::Or(items, _) | Expr::Coalesce(items, _) => {
                self.args(items.iter_mut())
            }
            _ => false,
        }
    }

    /// Rewrites the `.` and `[]` chain `expr` and the calls in it.
    fn chain(&self, expr: &mut Expr) -> bool {
        let (mut first, mut steps) = Link::split(std::mem::take(expr));
        let mut changed = self.expr(&mut first);
        for step in &mut steps {
            changed |= match &mut step.expr {
                Expr::MethodCall(call, _) => self.args(&mut call.args),
                Expr::Property(..) => false,
                index => self.expr(index),
            };
        }
        let copy_at = match &first {
            Expr::Variable(var, ..) if var.2.is_empty() && self.is_root(&var.1) => {
                let following = self.following(&var.1);
                steps.iter().position(|step| {
                    step.kind == Kind::Dot
                        && method_args(&step.expr).any(|arg| following.escapes(arg))
                })
            }
            _ => None,
        };
        if let Some(at) = copy_at {
            let rest = steps.split_off(at);
            // A `?.` before the call that stops the chain gives `()`, so the call goes after one too.
            let elvis = steps
                .iter()
                .any(|step| step.flags.intersects(ASTFlags::NEGATED));
            let start = first.start_position();
            let receiver = Link::join(first, steps);
            first = Expr::Stmt(Box::new(StmtBlock::new(
                [Stmt::Expr(Box::new(receiver))],
                start,
                rhai::Position::NONE,
            )));
            steps = rest;
            if elvis {
                steps[0].flags |= ASTFlags::NEGATED;
            }
            changed = true;
        }
        *expr = Link::join(first, steps);
        changed
    }
}

/// Where the value of one read-only variable, `root`, can go in some code.
struct Following<'c, 'a> {
    code: &'c Code<'a>,
    root: String,
    held: Rc<HashSet<String>>,
}

impl Following<'_, '_> {
    /// Whether the variable `name` could hold `root`'s value, or is `root`.
    fn holds(&self, name: &str) -> bool {
        if self.code.declared.contains(name) {
            self.held.contains(name)
        } else {
            name == self.root
        }
    }

    /// Whether the value of `expr` could hold `root`'s value.
    fn escapes(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Variable(var, ..) => self.holds(&var.1),
            Expr::Dot(..) | Expr::Index(..) => {
                let (first, steps) = links(expr);
                let mut args = steps.iter().flat_map(|step| method_args(step.expr));
                match first {
                    // Reading into a value copies what it reads, so only what a call gives back could hold `root`,
                    // or what's read from a value holding it.
                    Expr::Variable(var, ..)
                        if *var.1 == *self.root && !self.code.declared.contains(&*var.1) =>
                    {
                        args.any(|a| self.escapes(a))
                    }
                    Expr::Variable(var, ..) => self.holds(&var.1) || args.any(|a| self.escapes(a)),
                    Expr::ThisPtr(_) => args.any(|a| self.escapes(a)),
                    first => {
                        self.escapes(first)
                            || steps.iter().any(|step| match step.expr {
                                Expr::MethodCall(call, _) => {
                                    call.args.iter().any(|a| self.escapes(a))
                                }
                                Expr::Property(..) => false,
                                index => self.escapes(index),
                            })
                    }
                }
            }
            Expr::FnCall(call, _) | Expr::MethodCall(call, _) => {
                call.args.iter().any(|a| self.escapes(a))
            }
            Expr::InterpolatedString(items, _) | Expr::Array(items, _) => {
                items.iter().any(|e| self.escapes(e))
            }
            Expr::Map(map, _) => map.0.iter().any(|(_, e)| self.escapes(e)),
            Expr::And(items, _) | Expr::Or(items, _) | Expr::Coalesce(items, _) => {
                items.iter().any(|e| self.escapes(e))
            }
            // A closure is a block sharing the variables it captures, then a call to `curry` passing them.
            Expr::Stmt(block) => block.statements().iter().any(|stmt| {
                !stmt.walk(&mut Vec::new(), &mut |path: &[ASTNode]| match path.last() {
                    Some(ASTNode::Expr(Expr::Variable(var, ..))) => !self.holds(&var.1),
                    _ => true,
                })
            }),
            Expr::Custom(..) => true,
            _ => false,
        }
    }
}

/// The names `statements` declare.
fn declared_in(statements: &[&Stmt]) -> HashSet<String> {
    let mut declared = HashSet::new();
    for stmt in statements {
        stmt.walk(&mut Vec::new(), &mut |path: &[ASTNode]| {
            match path.last() {
                Some(ASTNode::Stmt(Stmt::Var(var, ..))) => {
                    declared.insert(var.0.name.to_string());
                }
                Some(ASTNode::Stmt(Stmt::For(each, ..))) => {
                    declared.insert(each.0.name.to_string());
                    if let Some(counter) = &each.1 {
                        declared.insert(counter.name.to_string());
                    }
                }
                Some(ASTNode::Stmt(Stmt::TryCatch(flow, ..))) => {
                    if let Some(name) = variable_name(&flow.expr) {
                        declared.insert(name.to_string());
                    }
                }
                _ => (),
            }
            true
        });
    }
    declared
}

fn variable_name(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Variable(var, ..) => Some(var.1.as_str()),
        _ => None,
    }
}

/// The variable an assignment's target starts from.
fn variable_at_root(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Dot(chain, ..) | Expr::Index(chain, ..) => variable_at_root(&chain.lhs),
        expr => variable_name(expr),
    }
}

fn method_args(expr: &Expr) -> impl Iterator<Item = &Expr> {
    match expr {
        Expr::MethodCall(call, _) => call.args.as_slice(),
        _ => &[],
    }
    .iter()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Dot,
    Index,
}

/// One step of a `.` and `[]` chain: `.` and a property or method call, or `[` and an index.
struct Link<E> {
    kind: Kind,
    flags: ASTFlags,
    pos: rhai::Position,
    expr: E,
}

/// A chain's first expression, usually a variable, and its steps. Rhai nests a chain to the right: `a.b[c].d` is
/// `Dot(a, Index(b, Dot(c, d)))`, where each node's flags and position are those of the step after its left side,
/// and an index node whose index ends the chain is marked `BREAK`.
fn links(expr: &Expr) -> (&Expr, Vec<Link<&Expr>>) {
    let mut steps = Vec::new();
    let (first, mut rest) = match expr {
        Expr::Dot(chain, flags, pos) | Expr::Index(chain, flags, pos) => {
            (&chain.lhs, Some((kind_of(expr), *flags, *pos, &chain.rhs)))
        }
        expr => return (expr, steps),
    };
    while let Some((kind, flags, pos, expr)) = rest {
        let ends = kind == Kind::Index && flags.intersects(ASTFlags::BREAK);
        rest = None;
        let step = match expr {
            Expr::Dot(chain, f, p) | Expr::Index(chain, f, p) if !ends => {
                rest = Some((kind_of(expr), *f, *p, &chain.rhs));
                &chain.lhs
            }
            expr => expr,
        };
        steps.push(Link {
            kind,
            flags,
            pos,
            expr: step,
        });
    }
    (first, steps)
}

fn kind_of(expr: &Expr) -> Kind {
    if matches!(expr, Expr::Index(..)) {
        Kind::Index
    } else {
        Kind::Dot
    }
}

impl Link<Expr> {
    /// `expr`'s first expression and steps, as [`links`] gives them, owned.
    fn split(expr: Expr) -> (Expr, Vec<Self>) {
        let mut steps = Vec::new();
        let (first, mut rest) = match expr {
            Expr::Dot(chain, flags, pos) => (chain.lhs, Some((Kind::Dot, flags, pos, chain.rhs))),
            Expr::Index(chain, flags, pos) => {
                (chain.lhs, Some((Kind::Index, flags, pos, chain.rhs)))
            }
            expr => return (expr, steps),
        };
        while let Some((kind, flags, pos, expr)) = rest {
            let ends = kind == Kind::Index && flags.intersects(ASTFlags::BREAK);
            rest = None;
            let step = match expr {
                Expr::Dot(chain, f, p) if !ends => {
                    rest = Some((Kind::Dot, f, p, chain.rhs));
                    chain.lhs
                }
                Expr::Index(chain, f, p) if !ends => {
                    rest = Some((Kind::Index, f, p, chain.rhs));
                    chain.lhs
                }
                expr => expr,
            };
            steps.push(Self {
                kind,
                flags,
                pos,
                expr: step,
            });
        }
        (first, steps)
    }

    /// The chain of `first` and `steps`, nested as Rhai nests one, or `first` alone without steps.
    fn join(first: Expr, steps: Vec<Self>) -> Expr {
        let mut steps = steps.into_iter().rev();
        let Some(last) = steps.next() else {
            return first;
        };
        // Built from the end: `tail` is the chain from a step's expression on, `link` the step before it.
        let mut link = (last.kind, last.flags, last.pos);
        let mut tail = last.expr;
        let mut ends = true;
        for step in steps {
            tail = node(link, ends, step.expr, tail);
            link = (step.kind, step.flags, step.pos);
            ends = false;
        }
        node(link, ends, first, tail)
    }
}

/// The chain node for `lhs`, then the step `link`, then `rhs`; `ends` when `rhs` is the step's own expression.
fn node(
    (kind, flags, pos): (Kind, ASTFlags, rhai::Position),
    ends: bool,
    lhs: Expr,
    rhs: Expr,
) -> Expr {
    let chain = Box::new(BinaryExpr { lhs, rhs });
    match kind {
        Kind::Dot => Expr::Dot(chain, flags, pos),
        Kind::Index => {
            let mut flags = flags;
            flags.set(ASTFlags::BREAK, ends);
            Expr::Index(chain, flags, pos)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> rhai::Engine {
        rhai::Engine::new()
    }

    /// A scope holding `data` as a page's does: one shared, read-only map in a writable entry.
    fn page_scope() -> Scope<'static> {
        let data = engine()
            .eval::<Dynamic>(
                r#"#{ team: #{ lead: "G", tags: ["a", "b"], sub: #{ x: 1 } }, n: [1, 2] }"#,
            )
            .unwrap();
        let mut scope = Scope::new();
        scope.push("data", data.into_read_only().into_shared());
        scope.push_constant(
            "page",
            engine()
                .eval::<Dynamic>(r#"#{ title: "T", tags: ["x"] }"#)
                .unwrap(),
        );
        scope
    }

    fn run(code: &str) -> Result<String, String> {
        let engine = engine();
        let mut scope = page_scope();
        let ast = engine.compile(code).unwrap();
        let ast = for_scope(&ast, &scope).unwrap_or(ast);
        engine
            .eval_ast_with_scope::<Dynamic>(&mut scope, &ast)
            .map(|v| v.to_string())
            .map_err(|e| e.to_string())
    }

    fn rewrites(code: &str) -> bool {
        let scope = page_scope();
        for_scope(&engine().compile(code).unwrap(), &scope).is_some()
    }

    #[test]
    fn a_call_whose_closure_reads_its_root_runs_on_a_copy() {
        for (code, want) in [
            (
                "data.team.tags.map(|t| data.team.lead + t)",
                r#"["Ga", "Gb"]"#,
            ),
            ("data.team.tags.filter(|t| t != data.team.lead).len()", "2"),
            ("data.team.sub.keys().map(|k| data.team.sub[k])", "[1]"),
            ("data.n.map(|v| v + data.n.len()).len()", "2"),
            (
                "data.team?.tags.map(|t| data.team.lead + t)",
                r#"["Ga", "Gb"]"#,
            ),
            ("data.nope?.tags.map(|t| data.team.lead + t)", ""),
            (
                "data[\"team\"][\"tags\"].map(|t| data.team.lead + t)",
                r#"["Ga", "Gb"]"#,
            ),
            ("data.team.tags.map(|t| data.team.lead + t)[1].len()", "2"),
            ("page.tags.map(|t| page.title + t)", r#"["Tx"]"#),
            (
                "let f = |t| data.team.lead + t; data.team.tags.map(f)",
                r#"["Ga", "Gb"]"#,
            ),
            (
                "let g = |t| data.team.lead + t; data.team.tags.map(|t| g.call(t))",
                r#"["Ga", "Gb"]"#,
            ),
            (
                "let a = [data]; data.team.tags.map(|t| a[0].team.lead + t)",
                r#"["Ga", "Gb"]"#,
            ),
            (
                "if true { data.team.tags.map(|t| data.team.lead + t) }",
                r#"["Ga", "Gb"]"#,
            ),
            (
                "fn make(d) { |t| d.team.lead + t } data.team.tags.map(make(data))",
                r#"["Ga", "Gb"]"#,
            ),
            (
                "`${data.team.tags.map(|t| data.team.lead + t)}`",
                r#"["Ga", "Gb"]"#,
            ),
        ] {
            assert_eq!(run(code).as_deref(), Ok(want), "{code}");
        }
    }

    #[test]
    fn a_call_that_cannot_read_its_root_runs_as_written() {
        for code in [
            "data.team.tags.map(|t| t + 1)",
            "data.team.tags.contains(page.title)",
            "let t = page.title; data.team.tags.filter(|v| v == t)",
            "let lead = data.team.lead; data.team.tags.map(|t| lead + t)",
            "data.team.tags.filter(|v| v == page.title)",
            "data.team.tags.len()",
            "data.team.lead",
            "let xs = [1]; xs.map(|v| v + data.n.len())",
        ] {
            assert!(!rewrites(code), "{code}");
            assert!(run(code).is_ok(), "{code}: {:?}", run(code));
        }
    }

    #[test]
    fn a_variable_shadowing_a_read_only_one_is_left_alone() {
        // Rhai fails it as written: the closure shares `data`, which the chain holds locked.
        assert!(!rewrites(
            "let data = #{ t: [1] }; data.t.map(|v| data.t.len())"
        ));
    }

    #[test]
    fn a_closure_inside_a_closure_is_out_of_reach() {
        // The inner call is in the closure's body, which the rewrite can't replace.
        let out = run("data.team.tags.map(|t| data.team.tags.map(|u| data.team.lead + u))");
        assert!(out.unwrap_err().contains("Data race"));
    }

    #[test]
    fn chains_split_and_join_back_as_they_were() {
        for code in [
            "a.b.c",
            "a[1]",
            "a[1][2].b",
            "a.b[c.d].e(f)[0]",
            "a?.b[1]?.c(x)",
            "a.b(c).d[e].f(g)",
        ] {
            let ast = engine().compile(code).unwrap();
            let Some(Stmt::Expr(expr)) = ast.statements().first() else {
                panic!("{code}")
            };
            let (first, steps) = Link::split((**expr).clone());
            let joined = Link::join(first, steps);
            assert_eq!(format!("{joined:?}"), format!("{expr:?}"), "{code}");
        }
    }
}
