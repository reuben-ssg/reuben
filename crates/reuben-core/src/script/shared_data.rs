//! The site's `data`, and every taxonomy's terms, as one shared, read-only value that every page's scope holds,
//! instead of a copy per page.
//!
//! Copying `data` into each page's scope costs time and memory in proportion to the pages times the size of `data`,
//! which a site generating a page per item of a data file makes quadratic. A shared value is cloned by reference.
//! Rhai refuses any write into a read-only value, adding a key included, and through `this` too, so no script can
//! change what another page reads; a script that wants a value it can change copies it first.

use std::borrow::Borrow;
use std::sync::Mutex;
use std::thread::ThreadId;

use rhai::{Dynamic, Map, Scope};

/// `map` as a shared, read-only value: cloning it copies a reference, not the map, and code can't write into what it
/// holds.
pub(crate) fn shared(map: Map) -> Dynamic {
    Dynamic::from_map(map).into_read_only().into_shared()
}

/// A map handed to many scopes, each holding a clone of one shared value per thread and nesting level instead of a
/// copy. Rhai locks a shared value for every read of a key, a write lock when code calls a method on part of it, and
/// gives up with "Data race detected" when it stays locked for long: by another thread, or by a method call on it
/// that runs code reading it again, such as an include an include's block makes, or a closure reading it, which
/// [`super::retry`] renders again with copies.
pub(crate) struct PerThread<M> {
    map: M,
    values: Mutex<Vec<((ThreadId, usize), Dynamic)>>,
}

impl<M: Borrow<Map>> PerThread<M> {
    pub(crate) fn new(map: M) -> Self {
        Self {
            map,
            values: Mutex::default(),
        }
    }

    /// A read-only `map` for a scope at `level` of nesting: the shared value this thread made for the level.
    pub(crate) fn get(&self, level: usize) -> Dynamic {
        let key = (std::thread::current().id(), level);
        let mut values = self.values.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, value)) = values.iter().find(|(k, _)| *k == key) {
            return value.clone();
        }
        let value = shared(self.map.borrow().clone());
        values.push((key, value.clone()));
        value
    }

    /// The shared value for `level`, which a render using copies holds as its own, so each read of it gives a copy.
    pub(crate) fn for_render(&self, level: usize) -> Dynamic {
        super::retry::constant(self.get(level))
    }

    /// The map itself, for Reuben to read.
    pub(crate) fn map(&self) -> &Map {
        self.map.borrow()
    }
}

/// The site's `data` for the pages of one render.
pub struct PageData<'a>(PerThread<&'a Map>);

impl<'a> PageData<'a> {
    /// `map` is the site's `data`, which each thread copies once, the first time it pushes it.
    pub fn new(map: &'a Map) -> Self {
        Self(PerThread::new(map))
    }

    /// Pushes `data` onto a page's `scope`: the thread's shared value, held as the page's own when it renders with
    /// copies.
    pub(crate) fn push(&self, scope: &mut Scope<'static>) {
        scope.push_constant("data", self.0.for_render(0));
    }
}

/// Every declared taxonomy's terms, as `taxonomies`, for the pages of one render.
pub struct PageTaxonomies<'a>(PerThread<&'a Map>);

impl<'a> PageTaxonomies<'a> {
    /// `map` is each read taxonomy's terms by name, which each thread copies once, the first time it pushes it.
    pub fn new(map: &'a Map) -> Self {
        Self(PerThread::new(map))
    }

    /// Pushes `taxonomies` onto a page's `scope`, as [`PageData::push`] pushes `data`.
    pub(crate) fn push(&self, scope: &mut Scope<'static>) {
        scope.push_constant("taxonomies", self.0.for_render(0));
    }

    /// The terms themselves, by taxonomy, which a term page's `item` and a paginated page's `pager.items` come from.
    pub(crate) fn map(&self) -> &Map {
        self.0.map()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `code` does to `data` in a page's scope, and what another page's scope reads of `data.y` after it.
    fn run(code: &str) -> (Result<(), String>, Dynamic) {
        let engine = rhai::Engine::new();
        let fns = engine.eval::<Dynamic>("#{ f: || 1 }").unwrap();
        let map = Map::from_iter([
            ("x".into(), 1_i64.into()),
            ("a".into(), vec![fns, Dynamic::from_map(Map::new())].into()),
        ]);
        let data = PageData::new(&map);
        let mut scope = Scope::new();
        data.push(&mut scope);
        let ran = engine
            .run_with_scope(&mut scope, code)
            .map_err(|e| e.to_string());
        let mut other = Scope::new();
        data.push(&mut other);
        let y = engine.eval_with_scope::<Dynamic>(&mut other, "data.y ?? data.a[1].y");
        (ran, y.unwrap())
    }

    #[test]
    fn every_scope_on_a_thread_holds_one_shared_constant() {
        let map = Map::from_iter([("x".into(), 1_i64.into())]);
        let data = PageData::new(&map);
        let (mut a, mut b) = (Scope::new(), Scope::new());
        data.push(&mut a);
        data.push(&mut b);
        assert!(a.is_constant("data").unwrap());
        let (a, b) = (a.get("data").unwrap(), b.get("data").unwrap());
        assert!(a.is_shared() && a.is_read_only());
        let address = |value: &Dynamic| {
            std::ptr::from_ref::<Map>(&value.read_lock::<Map>().unwrap()) as usize
        };
        assert_eq!(address(a), address(b));
    }

    #[test]
    fn no_write_reaches_another_scope() {
        for code in [
            "data.y = 2",
            "data.a[1].y = 2",
            "data.a[1].mixin(#{ y: 2 })",
            "fn f() { this.y = 2 } data.a[1].f()",
            "data.a.map(|| { this.y = 2; this })",
            "data = #{ y: 2 }",
        ] {
            let (ran, y) = run(code);
            assert!(ran.is_err(), "{code}");
            assert!(y.is_unit(), "{code}: {y}");
        }
        let (ran, y) = run("let d = data; d.y = 2; d.a[1].y = 2; d.a[0].f.call()");
        assert_eq!(ran, Ok(()));
        assert!(y.is_unit(), "{y}");
    }
}
