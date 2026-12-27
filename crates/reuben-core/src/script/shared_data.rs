//! The site's `data` as one shared, read-only value that every page's scope holds, instead of a copy per page.
//!
//! Copying `data` into each page's scope costs time and memory in proportion to the pages times the size of `data`,
//! which a site generating a page per item of a data file makes quadratic. A shared value is cloned by reference.
//! Rhai still lets code add a key to a constant map, and through `this` assign into an element of one, so a script
//! that can do either first gives its scope its own copy, and what it adds stays on its page, as it did with a copy.
//! A function value can run code the script doesn't hold with `this` bound into `data`, so a `data` holding one is
//! copied for every page, and a script passing a function it doesn't define to a method of `data` gets its own copy.

use std::borrow::Borrow;
use std::collections::HashSet;
use std::sync::Mutex;
use std::thread::ThreadId;

use rhai::{AST, ASTNode, Dynamic, Expr, FnPtr, Map, Scope, Stmt};

/// The address of the map in the shared `data` a page's scope started with, so a script that can write through it gets
/// the scope its own copy first. Like [`super::MODULES_VAR`], no script can read or shadow it.
pub(crate) const SHARED_DATA_VAR: &str = "<shared data>";

/// `map` as a shared, read-only value: cloning it copies a reference, not the map, and code can't assign into what it
/// holds.
pub(crate) fn shared(map: Map) -> Dynamic {
    Dynamic::from_map(map).into_read_only().into_shared()
}

/// A map handed to many scopes, each holding a clone of one shared value per thread and nesting level instead of a
/// copy. Rhai locks a shared value for every read of a key, and gives up with an error when it stays locked for long:
/// by another thread, or by a method call on it that runs code reading it again, such as an include an include's
/// block makes.
pub(crate) struct PerThread<M> {
    map: M,
    holds_fn: bool,
    values: Mutex<Vec<((ThreadId, usize), Dynamic)>>,
}

impl<M: Borrow<Map>> PerThread<M> {
    pub(crate) fn new(map: M) -> Self {
        Self {
            holds_fn: holds_fn(map.borrow()),
            map,
            values: Mutex::default(),
        }
    }

    /// A read-only `map` for a scope at `level` of nesting: the shared value this thread made for the level, or a
    /// copy of its own when the map holds a function value.
    pub(crate) fn get(&self, level: usize) -> Dynamic {
        if self.holds_fn {
            return self.copy();
        }
        let key = (std::thread::current().id(), level);
        let mut values = self.values.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, value)) = values.iter().find(|(k, _)| *k == key) {
            return value.clone();
        }
        let value = shared(self.map.borrow().clone());
        values.push((key, value.clone()));
        value
    }

    /// A read-only copy of `map` that no other scope holds.
    pub(crate) fn copy(&self) -> Dynamic {
        Dynamic::from_map(self.map.borrow().clone()).into_read_only()
    }
}

/// Whether `map` holds a function value anywhere.
fn holds_fn(map: &Map) -> bool {
    fn walk(value: &Dynamic) -> bool {
        if value.is_fnptr() {
            return true;
        }
        if let Some(map) = value.read_lock::<Map>() {
            return map.values().any(walk);
        }
        if let Some(array) = value.read_lock::<rhai::Array>() {
            return array.iter().any(walk);
        }
        false
    }
    map.values().any(walk)
}

/// The site's `data` for the pages of one render.
pub struct PageData<'a>(PerThread<&'a Map>);

impl<'a> PageData<'a> {
    /// `map` is the site's `data`, which each thread copies once, the first time it pushes it.
    pub fn new(map: &'a Map) -> Self {
        Self(PerThread::new(map))
    }

    /// Pushes `data` onto a page's `scope`. Call [`PageData::mark`] once the page's other constants are pushed.
    pub(crate) fn push(&self, scope: &mut Scope<'static>) {
        // Rhai asks the shared map, which is read-only, whether code may assign into the value or call a method that
        // changes it, so code sees a constant as before. Only the scope entry is writable, which lets
        // `own_data_before` swap in a copy. A copy of its own needs no swap, and a writable entry would make it
        // writable.
        let data = self.0.get(0);
        if data.is_shared() {
            scope.push("data", data);
        } else {
            scope.push_constant("data", data);
        }
    }

    /// Records which `data` the scope [`PageData::push`] pushed onto holds, for [`own_data_before`], when it's the
    /// shared one. It goes after the page's constants, so they keep their places.
    pub(crate) fn mark(scope: &mut Scope<'static>) {
        if let Some(address) = scope
            .get("data")
            .filter(|data| data.is_shared())
            .and_then(map_address)
        {
            scope.push_constant(SHARED_DATA_VAR, address);
        }
    }
}

/// Where the map `value` holds lives, which a clone of a shared value shares and a copy doesn't.
fn map_address(value: &Dynamic) -> Option<usize> {
    value
        .read_lock::<Map>()
        .map(|map| std::ptr::from_ref::<Map>(&map) as usize)
}

/// Gives `scope` its own copy of `data` before `ast` runs in it, when `ast` can write into `data` and the scope still
/// holds the shared one, so nothing it writes reaches another page.
pub(crate) fn own_data_before(scope: &mut Scope<'static>, ast: &AST) {
    let Some(shared) = scope.get_value::<usize>(SHARED_DATA_VAR) else {
        return;
    };
    let Some(data) = scope.get_mut("data") else {
        return;
    };
    if map_address(data) == Some(shared) && writes_through(ast, &["data"]) {
        *data = data.flatten_clone().into_read_only();
    }
}

/// Whether `ast`, functions and closures included, can write into anything reached from one of the variables `roots`
/// or from `this`, the ways code can write into a value it didn't copy. Anything else it writes into is a variable or
/// a copy of its own.
///
/// It can when it assigns into one, or calls a method on one passing a value that could be a function `ast` doesn't
/// define: a method such as `map` calls the function with `this` bound to what it's called on, and what that function
/// writes isn't in `ast`. Rhai checks native methods that change a value against its being read-only itself.
pub(crate) fn writes_through(ast: &AST, roots: &[&str]) -> bool {
    let defined: HashSet<&str> = ast.iter_functions().map(|f| f.name).collect();
    !ast.walk(&mut |path: &[ASTNode]| match path.last() {
        Some(ASTNode::Stmt(Stmt::Assignment(assignment))) => {
            !starts_at_root(&assignment.1.lhs, roots)
        }
        Some(ASTNode::Expr(Expr::Dot(chain, ..) | Expr::Index(chain, ..)))
            if starts_at_root(&chain.lhs, roots) =>
        {
            !passes_foreign_fn(&chain.rhs, &defined)
        }
        _ => true,
    })
}

/// Whether the `.` and `[]` chain `expr` starts from one of `roots` or `this`.
fn starts_at_root(expr: &Expr, roots: &[&str]) -> bool {
    match expr {
        Expr::Variable(var, ..) => roots.contains(&var.1.as_str()),
        Expr::ThisPtr(_) => true,
        Expr::Dot(chain, ..) | Expr::Index(chain, ..) => starts_at_root(&chain.lhs, roots),
        _ => false,
    }
}

/// Whether a method call in the rest of a chain, `expr`, passes an argument that could be a function not in `defined`.
fn passes_foreign_fn(expr: &Expr, defined: &HashSet<&str>) -> bool {
    match expr {
        Expr::Dot(chain, ..) | Expr::Index(chain, ..) => {
            passes_foreign_fn(&chain.lhs, defined) || passes_foreign_fn(&chain.rhs, defined)
        }
        Expr::MethodCall(call, _) => !call.args.iter().all(|arg| no_foreign_fn(arg, defined)),
        _ => false,
    }
}

/// Whether `arg` is sure not to be a function value other than one of `defined`: a literal, or a closure or `Fn`
/// naming a function of `ast`, with what it captures.
fn no_foreign_fn(arg: &Expr, defined: &HashSet<&str>) -> bool {
    match arg {
        Expr::BoolConstant(..)
        | Expr::IntegerConstant(..)
        | Expr::FloatConstant(..)
        | Expr::CharConstant(..)
        | Expr::StringConstant(..)
        | Expr::InterpolatedString(..)
        | Expr::Unit(_) => true,
        Expr::DynamicConstant(value, _) => value
            .read_lock::<FnPtr>()
            .is_none_or(|f| defined.contains(f.fn_name())),
        Expr::Array(items, _) => items.iter().all(|item| no_foreign_fn(item, defined)),
        Expr::Map(map, _) => {
            map.0.iter().all(|(_, value)| no_foreign_fn(value, defined))
                && map.1.values().all(|value| {
                    value
                        .read_lock::<FnPtr>()
                        .is_none_or(|f| defined.contains(f.fn_name()))
                })
        }
        // A closure that captures variables is the closure curried with them, after a statement sharing them.
        Expr::FnCall(call, _) => is_curry(call) && no_foreign_fn(&call.args[0], defined),
        Expr::Stmt(block) => match block.statements().last() {
            Some(Stmt::FnCall(call, _)) => is_curry(call) && no_foreign_fn(&call.args[0], defined),
            Some(Stmt::Expr(expr)) => no_foreign_fn(expr, defined),
            _ => false,
        },
        _ => false,
    }
}

fn is_curry(call: &rhai::FnCallExpr) -> bool {
    call.namespace.is_empty() && call.name == "curry" && !call.args.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn writes(code: &str) -> bool {
        writes_through(&rhai::Engine::new().compile(code).unwrap(), &["data"])
    }

    #[test]
    fn assignments_through_data_or_this_write() {
        for code in [
            "data.x = 1",
            "data.a.b[0].c = 1",
            "data[\"x\"] = 1",
            "data?.x = 1",
            "data.x += 1",
            "fn f() { this.x = 1 }",
            "fn f() { this = 1 }",
            "fn f() { this[0].x = 1 }",
            "let c = || { this.seen = true; this };",
            "let c = || { data.x = 1 };",
            "if a { while b { data.x = 1 } }",
        ] {
            assert!(writes(code), "{code}");
        }
    }

    #[test]
    fn passing_a_function_from_elsewhere_to_a_method_writes() {
        for code in [
            "data.crew.people.map(m::marker())",
            "let f = m::marker(); data.crew.people.map(f)",
            "data.crew.people.map(Fn(name))",
            "data.crew.people.map(Fn(\"push\"))",
            "data.crew.people.map([m::marker()])",
            "data[\"crew\"].people[0].call(f)",
            "data.crew.people.filter(|p| true).map(f)",
            "fn each(f) { this.map(f) }",
            "fn each() { this.people.map(m::marker()) }",
        ] {
            assert!(writes(code), "{code}");
        }
    }

    #[test]
    fn passing_literals_or_its_own_functions_does_not() {
        for code in [
            "data.crew.people.map(|p| p.name)",
            "let t = 1; data.crew.people.filter(|p| p.n == t)",
            "fn named(p) { p.name } data.crew.people.map(Fn(\"named\"))",
            "data.crew.contains(\"people\")",
            "data.crew.people.len()",
            "data.crew.people.map(|p| p.tags.map(f))",
            "m::f(data.crew.people)",
            "fn each(f) { f.map(g) }",
        ] {
            assert!(!writes(code), "{code}");
        }
    }

    #[test]
    fn data_holding_a_function_is_copied_for_every_scope() {
        let engine = rhai::Engine::new();
        let fns = engine.eval::<Dynamic>("#{ f: || 1 }").unwrap();
        let map = Map::from_iter([("a".into(), vec![fns].into())]);
        let data = PageData::new(&map);
        let mut scope = Scope::new();
        data.push(&mut scope);
        PageData::mark(&mut scope);
        assert!(!scope.get("data").unwrap().is_shared());
        assert!(scope.get("data").unwrap().is_read_only());
        assert!(scope.get(SHARED_DATA_VAR).is_none());
        let plain = Map::from_iter([("a".into(), vec![Dynamic::from(1_i64)].into())]);
        let mut scope = Scope::new();
        PageData::new(&plain).push(&mut scope);
        assert!(scope.get("data").unwrap().is_shared());
    }

    #[test]
    fn reads_and_writes_to_copies_do_not() {
        for code in [
            "data.x",
            "let d = data; d.x = 1; d.y.z = 2",
            "let x = data.x; x = 2",
            "data.x == 1",
            "fn f(d) { d.x = 1 } f(data)",
            "let t = this_one; t.x = 1",
        ] {
            assert!(!writes(code), "{code}");
        }
    }

    #[test]
    fn a_writing_script_gets_its_own_copy_once() {
        let map = Map::from_iter([("x".into(), 1_i64.into())]);
        let data = PageData::new(&map);
        let mut scope = Scope::new();
        data.push(&mut scope);
        PageData::mark(&mut scope);
        let engine = rhai::Engine::new();
        let reads = engine.compile("data.x").unwrap();
        own_data_before(&mut scope, &reads);
        assert!(scope.get("data").unwrap().is_shared());
        let adds = engine.compile("data.y = 2").unwrap();
        own_data_before(&mut scope, &adds);
        assert!(!scope.get("data").unwrap().is_shared());
        assert!(scope.get("data").unwrap().is_read_only());
        engine.run_ast_with_scope(&mut scope, &adds).unwrap();
        let mut other = Scope::new();
        data.push(&mut other);
        let read = engine.compile("data.y").unwrap();
        let y = engine.eval_ast_with_scope::<Dynamic>(&mut other, &read);
        assert!(y.unwrap().is_unit());
    }
}
