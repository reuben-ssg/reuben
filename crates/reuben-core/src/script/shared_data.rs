//! The site's `data` as one shared, read-only value that every page's scope holds, instead of a copy per page.
//!
//! Copying `data` into each page's scope costs time and memory in proportion to the pages times the size of `data`,
//! which a site generating a page per item of a data file makes quadratic. A shared value is cloned by reference.
//! Rhai still lets code add a key to a constant map, and through `this` assign into an element of one, so a script
//! that can do either first gives its scope its own copy, and what it adds stays on its page, as it did with a copy.

use std::sync::Mutex;
use std::thread::ThreadId;

use rhai::{AST, ASTNode, Dynamic, Expr, Map, Scope, Stmt};

/// The address of the map in the shared `data` a page's scope started with, so a script that can write through it gets
/// the scope its own copy first. Like [`super::MODULES_VAR`], no script can read or shadow it.
pub(crate) const SHARED_DATA_VAR: &str = "<shared data>";

/// `map` as a shared, read-only value: cloning it copies a reference, not the map, and code can't assign into what it
/// holds.
pub(crate) fn shared(map: Map) -> Dynamic {
    Dynamic::from_map(map).into_read_only().into_shared()
}

/// The site's `data` for the pages of one render. Each thread gets its own shared value: Rhai locks a shared value
/// for every read of a key, and gives up with an error when another thread holds it for long.
pub struct PageData<'a> {
    map: &'a Map,
    per_thread: Mutex<Vec<(ThreadId, Dynamic)>>,
}

impl<'a> PageData<'a> {
    /// `map` is the site's `data`, which each thread copies once, the first time it pushes it.
    pub fn new(map: &'a Map) -> Self {
        Self {
            map,
            per_thread: Mutex::default(),
        }
    }

    /// Pushes `data` onto a page's `scope`. Call [`PageData::mark`] once the page's other constants are pushed.
    pub(crate) fn push(&self, scope: &mut Scope<'static>) {
        let thread = std::thread::current().id();
        let value = {
            let mut values = self.per_thread.lock().unwrap_or_else(|e| e.into_inner());
            match values.iter().find(|(t, _)| *t == thread) {
                Some((_, value)) => value.clone(),
                None => {
                    let value = shared(self.map.clone());
                    values.push((thread, value.clone()));
                    value
                }
            }
        };
        // Rhai asks the shared map, which is read-only, whether code may assign into the value or call a method that
        // changes it, so code sees a constant as before. Only the scope entry is writable, which lets
        // `own_data_before` swap in a copy.
        scope.push("data", value);
    }

    /// Records which `data` the scope [`PageData::push`] pushed onto holds, for [`own_data_before`]. It goes after
    /// the page's constants, so they keep their places.
    pub(crate) fn mark(scope: &mut Scope<'static>) {
        if let Some(address) = scope.get("data").and_then(map_address) {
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
    if map_address(data) == Some(shared) && writes_through(ast) {
        *data = data.flatten_clone().into_read_only();
    }
}

/// Whether `ast`, functions and closures included, assigns into anything reached from `data` or `this`, the two ways
/// code can write into a value it didn't copy. Anything else it writes into is a variable or a copy of its own.
fn writes_through(ast: &AST) -> bool {
    !ast.walk(&mut |path: &[ASTNode]| match path.last() {
        Some(ASTNode::Stmt(Stmt::Assignment(assignment))) => {
            !starts_at_data_or_this(&assignment.1.lhs)
        }
        _ => true,
    })
}

/// Whether the `.` and `[]` chain `expr` starts from `data` or `this`.
fn starts_at_data_or_this(expr: &Expr) -> bool {
    match expr {
        Expr::Variable(var, ..) => var.1 == "data",
        Expr::ThisPtr(_) => true,
        Expr::Dot(chain, ..) | Expr::Index(chain, ..) => starts_at_data_or_this(&chain.lhs),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn writes(code: &str) -> bool {
        writes_through(&rhai::Engine::new().compile(code).unwrap())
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
