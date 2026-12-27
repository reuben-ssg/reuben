//! The site's `data` as one shared, read-only value that every page's scope holds, instead of a copy per page.
//!
//! Copying `data` into each page's scope costs time and memory in proportion to the pages times the size of `data`,
//! which a site generating a page per item of a data file makes quadratic. A shared value is cloned by reference.
//! Rhai still lets code add a key to a constant map, and through `this` assign into an element of one, so a script
//! that can do either first gives its scope its own copy, and what it adds stays on its page, as it did with a copy.
//! A function value can run code the script doesn't hold with `this` bound into `data`, so a `data` holding one is
//! copied for every page. So can a module's typed method, such as `fn map.poke()`, which code calls on a value without
//! the module's name, so a script that could call one on `data` gets its own copy.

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
pub(crate) fn own_data_before(scope: &mut Scope<'static>, ast: &AST, methods: &HashSet<String>) {
    let Some(shared) = scope.get_value::<usize>(SHARED_DATA_VAR) else {
        return;
    };
    let Some(data) = scope.get_mut("data") else {
        return;
    };
    if map_address(data) == Some(shared) && writes_through(ast, &["data"], methods) {
        *data = data.flatten_clone().into_read_only();
    }
}

/// Whether `ast`, functions and closures included, can write into anything reached from one of the variables `roots`
/// or from `this`, the ways code can write into a value it didn't copy, in a site whose modules define the typed
/// `methods`. Anything else it writes into is a variable or a copy of its own.
///
/// It can when it assigns into one, or calls a method on one that could run one of `methods`, which `ast` doesn't
/// hold: by its name, or by passing a function value that could name one to a method such as `map`, which calls it
/// with `this` bound to what it's called on. Rhai finds the function a value names in the code that made it or among
/// the typed methods of the modules imported, so a closure or another function from elsewhere fails with "Function
/// not found", and without typed methods an argument can't write. Rhai checks native methods that change a value
/// against its being read-only itself.
pub(crate) fn writes_through(ast: &AST, roots: &[&str], methods: &HashSet<String>) -> bool {
    !ast.walk(&mut |path: &[ASTNode]| match path.last() {
        Some(ASTNode::Stmt(Stmt::Assignment(assignment))) => {
            !starts_at_root(&assignment.1.lhs, roots)
        }
        Some(ASTNode::Expr(Expr::Dot(chain, ..) | Expr::Index(chain, ..)))
            if starts_at_root(&chain.lhs, roots) =>
        {
            !reaches_method(&chain.rhs, methods)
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

/// Whether a method call in the rest of a chain, `expr`, could run one of `methods`.
fn reaches_method(expr: &Expr, methods: &HashSet<String>) -> bool {
    match expr {
        Expr::Dot(chain, ..) | Expr::Index(chain, ..) => {
            reaches_method(&chain.lhs, methods) || reaches_method(&chain.rhs, methods)
        }
        Expr::MethodCall(call, _) => {
            methods.contains(call.name.as_str())
                || !methods.is_empty() && call.args.iter().any(|arg| may_name(arg, methods))
        }
        _ => false,
    }
}

/// Whether `arg` could be a function value naming one of `methods`: it can unless it's a literal, or a closure or `Fn`
/// naming another function, with what it captures.
fn may_name(arg: &Expr, methods: &HashSet<String>) -> bool {
    let names = |value: &Dynamic| {
        value
            .read_lock::<FnPtr>()
            .is_some_and(|f| methods.contains(f.fn_name()))
    };
    match arg {
        Expr::BoolConstant(..)
        | Expr::IntegerConstant(..)
        | Expr::FloatConstant(..)
        | Expr::CharConstant(..)
        | Expr::StringConstant(..)
        | Expr::InterpolatedString(..)
        | Expr::Unit(_) => false,
        Expr::DynamicConstant(value, _) => names(value),
        Expr::Array(items, _) => items.iter().any(|item| may_name(item, methods)),
        Expr::Map(map, _) => {
            map.0.iter().any(|(_, value)| may_name(value, methods)) || map.1.values().any(names)
        }
        // A closure that captures variables is the closure curried with them, after a statement sharing them.
        Expr::FnCall(call, _) if is_curry(call) => may_name(&call.args[0], methods),
        Expr::Stmt(block) => match block.statements().last() {
            Some(Stmt::FnCall(call, _)) if is_curry(call) => may_name(&call.args[0], methods),
            Some(Stmt::Expr(expr)) => may_name(expr, methods),
            _ => true,
        },
        _ => true,
    }
}

fn is_curry(call: &rhai::FnCallExpr) -> bool {
    call.namespace.is_empty() && call.name == "curry" && !call.args.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether `code` can write through `data` or `this` in a site whose modules define the typed `methods`.
    fn writes_with(code: &str, methods: &[&str]) -> bool {
        let methods = methods.iter().map(|m| m.to_string()).collect();
        writes_through(
            &rhai::Engine::new().compile(code).unwrap(),
            &["data"],
            &methods,
        )
    }

    fn writes(code: &str) -> bool {
        writes_with(code, &[])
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
    fn calling_a_module_method_on_data_or_this_writes() {
        for code in [
            "data.team.poke()",
            "data.poke()",
            "data.items[0].poke()",
            "data[\"team\"]?.poke()",
            "(data.team).poke().x",
            "data.team.tags.len() + data.team.poke()",
            "fn f() { this.poke() }",
            "data.items.map(|| this.poke())",
        ] {
            assert!(writes_with(code, &["poke"]), "{code}");
            assert!(!writes_with(code, &["prod"]), "{code}");
            assert!(!writes(code), "{code}");
        }
    }

    #[test]
    fn passing_what_could_name_a_module_method_writes() {
        for code in [
            "data.team.call(Fn(\"poke\"))",
            "data.crew.people.map(Fn(name))",
            "data.crew.people.map(m::marker())",
            "let f = Fn(\"poke\"); data.crew.people.map(f)",
            "data.crew.people.map([m::marker()])",
            "data[\"crew\"].people[0].call(f)",
            "data.crew.people.filter(|p| true).map(f)",
            "fn each(f) { this.map(f) }",
            "data.tags.contains(item.tag)",
        ] {
            assert!(writes_with(code, &["poke"]), "{code}");
            assert!(!writes(code), "{code}");
        }
    }

    #[test]
    fn method_calls_that_cannot_reach_a_module_method_do_not() {
        for code in [
            "data.tags.contains(item.tag)",
            "data.list.index_of(page.slug)",
            "data.crew.people.map(f)",
            "data.crew.people.map(m::marker())",
            "fn each(f) { this.map(f) }",
            "data.team.poke()",
        ] {
            assert!(!writes(code), "{code}");
        }
        for code in [
            "data.crew.people.map(|p| p.name)",
            "let t = 1; data.crew.people.filter(|p| p.n == t)",
            "fn named(p) { p.name } data.crew.people.map(Fn(\"named\"))",
            "data.crew.people.map(Fn(\"push\"))",
            "data.crew.contains(\"people\")",
            "data.crew.people.len()",
            "m::f(data.crew.people)",
            "fn each(f) { f.map(g) }",
            "let t = data.team; t.poke()",
            "for t in data.items { t.poke() }",
            "fn f(t) { t.poke() } f(data.team)",
            "poke(data.team)",
        ] {
            assert!(!writes_with(code, &["poke"]), "{code}");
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
        own_data_before(&mut scope, &reads, &HashSet::new());
        assert!(scope.get("data").unwrap().is_shared());
        let adds = engine.compile("data.y = 2").unwrap();
        own_data_before(&mut scope, &adds, &HashSet::new());
        assert!(!scope.get("data").unwrap().is_shared());
        assert!(scope.get("data").unwrap().is_read_only());
        let refused = engine.run_ast_with_scope(&mut scope, &adds).unwrap_err();
        assert!(
            matches!(*refused, rhai::EvalAltResult::ErrorAssignmentToConstant(ref name, _) if name == "data"),
            "{refused}"
        );
        let mut other = Scope::new();
        data.push(&mut other);
        let read = engine.compile("data.y").unwrap();
        let y = engine.eval_ast_with_scope::<Dynamic>(&mut other, &read);
        assert!(y.unwrap().is_unit());
    }
}
