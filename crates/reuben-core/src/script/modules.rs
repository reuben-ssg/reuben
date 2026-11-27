//! Finds and compiles each module file once per build, and serves Rhai's `import` from that cache.

use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::ThreadId;

use rhai::{Engine, EvalAltResult, Module, Position, Shared};

use super::lookup::{self, Kind, LookupError, Roots};
use super::{ScriptError, file_span, parse_message};
use crate::error::{Error, ErrorKind};

type Compiled = Result<Shared<Module>, Error>;

/// The build's module cache, shared by every thread rendering with the engine it's installed in.
/// Cloning shares the same cache.
#[derive(Clone)]
pub(crate) struct ModuleRegistry(Arc<Inner>);

struct Inner {
    roots: Roots,
    state: Mutex<State>,
    compiles: AtomicUsize,
}

#[derive(Default)]
struct State {
    cells: HashMap<PathBuf, Arc<OnceLock<Compiled>>>,
    /// The source of each module that compiled, by path, so listing them is in a stable order.
    sources: BTreeMap<PathBuf, String>,
    /// The modules each thread is compiling, outermost first.
    stacks: HashMap<ThreadId, Vec<PathBuf>>,
    /// The module each thread is waiting on another thread to compile.
    waiting: HashMap<ThreadId, PathBuf>,
}

impl State {
    /// The import chain that would loop if `me` waited for `key`, or `None` when waiting is safe.
    /// The chain may run through other threads: a thread compiling `a` waits for `b`, which another thread is
    /// compiling and which imports `a`; waiting there would deadlock both.
    fn cycle(&self, me: ThreadId, key: &Path) -> Option<Vec<PathBuf>> {
        let mine = self.stacks.get(&me).map_or(&[][..], Vec::as_slice);
        if let Some(i) = mine.iter().position(|k| k == key) {
            let mut chain = mine[i..].to_vec();
            chain.push(key.to_path_buf());
            return Some(chain);
        }
        let mut chain = mine.to_vec();
        let mut target = key;
        for _ in 0..self.stacks.len() {
            let (thread, stack) = self
                .stacks
                .iter()
                .find(|(t, s)| **t != me && s.iter().any(|k| k == target))?;
            let i = stack.iter().position(|k| k == target)?;
            chain.extend_from_slice(&stack[i..]);
            let next = self.waiting.get(thread)?;
            if let Some(j) = mine.iter().position(|k| k == next) {
                chain.push(next.clone());
                return Some(chain.split_off(j));
            }
            target = next;
        }
        None
    }
}

impl ModuleRegistry {
    pub(crate) fn new(roots: Roots) -> Self {
        Self(Arc::new(Inner {
            roots,
            state: Mutex::default(),
            compiles: AtomicUsize::new(0),
        }))
    }

    /// The file a module name refers to, which is the key `get` takes.
    pub(crate) fn key_for(&self, name: &str, from: Option<&Path>) -> Result<PathBuf, LookupError> {
        lookup::find(&self.0.roots, Kind::Module, name, from)
    }

    /// The module compiled from `key`, compiling it on first use.
    /// The first thread to ask compiles it; the others wait for that result.
    pub(crate) fn get(&self, engine: &Engine, key: &Path) -> Compiled {
        let me = std::thread::current().id();
        let (cell, owner) = {
            let mut state = self.lock();
            if let Some(done) = state.cells.get(key).and_then(|c| c.get()) {
                return done.clone();
            }
            if let Some(chain) = state.cycle(me, key) {
                return Err(self.cycle_error(key, &chain));
            }
            let cell = state.cells.entry(key.to_path_buf()).or_default().clone();
            let owned = state
                .stacks
                .iter()
                .any(|(t, s)| *t != me && s.iter().any(|k| k == key));
            if owned {
                state.waiting.insert(me, key.to_path_buf());
            } else {
                state.stacks.entry(me).or_default().push(key.to_path_buf());
            }
            (cell, !owned)
        };
        let result = cell.get_or_init(|| self.compile(engine, key)).clone();
        let mut state = self.lock();
        if owner {
            if let Some(stack) = state.stacks.get_mut(&me) {
                stack.pop();
                if stack.is_empty() {
                    state.stacks.remove(&me);
                }
            }
        } else {
            state.waiting.remove(&me);
        }
        result
    }

    /// The source of every module compiled so far, in path order.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "modules_mention reads this from Task 2")
    )]
    pub(crate) fn sources(&self) -> Vec<String> {
        self.lock().sources.values().cloned().collect()
    }

    #[cfg(test)]
    pub(crate) fn compile_count(&self) -> usize {
        self.0.compiles.load(Ordering::Relaxed)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn compile(&self, engine: &Engine, key: &Path) -> Compiled {
        self.0.compiles.fetch_add(1, Ordering::Relaxed);
        let fail = |message: String, pos: Position| {
            Error::new(
                key,
                ErrorKind::Script(ScriptError {
                    message,
                    location: file_span(pos),
                    stack: Vec::new(),
                }),
            )
        };
        let src = std::fs::read_to_string(key).map_err(|e| Error::new(key, e))?;
        let mut ast = engine
            .compile(&src)
            .map_err(|e| fail(parse_message(&e), e.position()))?;
        // `./` imports inside the module resolve against this source.
        ast.set_source(key.display().to_string());
        let module =
            Module::eval_ast_as_new(rhai::Scope::new(), &ast, engine).map_err(|mut e| {
                let pos = e.take_position();
                fail(e.to_string(), pos)
            })?;
        self.lock().sources.insert(key.to_path_buf(), src);
        Ok(module.into())
    }

    fn cycle_error(&self, key: &Path, chain: &[PathBuf]) -> Error {
        let chain = chain
            .iter()
            .map(|p| self.short(p))
            .collect::<Vec<_>>()
            .join(" → ");
        Error::new(
            key,
            ErrorKind::Script(ScriptError {
                message: format!("modules import each other in a loop: {chain}"),
                location: None,
                stack: Vec::new(),
            }),
        )
    }

    /// `path` relative to the `modules/` folder or the site that holds it, with `/` separators.
    fn short(&self, path: &Path) -> String {
        let roots = &self.0.roots;
        let bases = [
            Some(roots.site.join("modules")),
            roots.theme.as_ref().map(|t| t.join("modules")),
            Some(roots.site.clone()),
        ];
        let rest = bases
            .into_iter()
            .flatten()
            .filter_map(|b| b.canonicalize().ok())
            .find_map(|b| path.strip_prefix(b).ok().map(Path::to_path_buf));
        match rest {
            Some(rest) => rest
                .components()
                .filter_map(|c| match c {
                    Component::Normal(s) => Some(s.to_string_lossy()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("/"),
            None => path.display().to_string(),
        }
    }
}

impl rhai::ModuleResolver for ModuleRegistry {
    fn resolve(
        &self,
        engine: &Engine,
        source: Option<&str>,
        path: &str,
        pos: Position,
    ) -> Result<Shared<Module>, Box<EvalAltResult>> {
        let in_module = |message: String| {
            Box::new(EvalAltResult::ErrorInModule(
                path.to_string(),
                Box::new(EvalAltResult::ErrorRuntime(message.into(), Position::NONE)),
                pos,
            ))
        };
        let from = source.filter(|s| !s.is_empty()).map(Path::new);
        let key = self.key_for(path, from).map_err(|e| in_module(e.0))?;
        self.get(engine, &key).map_err(|e| in_module(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use assert_fs::TempDir;
    use assert_fs::prelude::*;

    use super::*;
    use crate::error::ErrorKind;

    fn site(files: &[(&str, &str)]) -> (TempDir, ModuleRegistry, rhai::Engine) {
        let dir = TempDir::new().unwrap();
        for (path, src) in files {
            dir.child(path).write_str(src).unwrap();
        }
        let registry = ModuleRegistry::new(Roots {
            site: dir.path().to_path_buf(),
            theme: None,
        });
        let mut engine = rhai::Engine::new();
        engine.set_module_resolver(registry.clone());
        (dir, registry, engine)
    }

    #[test]
    fn module_compiles_once_for_many_gets() {
        let (_dir, registry, engine) = site(&[("modules/price.rhai", "fn double(x) { x * 2 }")]);
        let key = registry.key_for("price", None).unwrap();
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..100 {
                        registry.get(&engine, &key).unwrap();
                    }
                });
            }
        });
        assert_eq!(registry.compile_count(), 1);
    }

    #[test]
    fn import_resolves_through_the_registry() {
        let (_dir, _registry, engine) = site(&[("modules/price.rhai", "fn double(x) { x * 2 }")]);
        let n = engine
            .eval::<i64>(r#"import "price" as p; p::double(2)"#)
            .unwrap();
        assert_eq!(n, 4);
    }

    #[test]
    fn module_imports_a_relative_module() {
        let (_dir, _registry, engine) = site(&[
            ("modules/a.rhai", "import \"./b\" as b;\nfn f() { b::g() }"),
            ("modules/b.rhai", "fn g() { 7 }"),
        ]);
        let n = engine.eval::<i64>(r#"import "a" as a; a::f()"#).unwrap();
        assert_eq!(n, 7);
    }

    #[test]
    fn import_cycle_is_an_error_naming_the_chain() {
        let (_dir, registry, engine) = site(&[
            ("modules/a.rhai", "import \"b\" as b;\nfn f() { b::g() }"),
            ("modules/b.rhai", "import \"a\" as a;\nfn g() { 1 }"),
        ]);
        let key = registry.key_for("a", None).unwrap();
        let err = registry.get(&engine, &key).unwrap_err();
        assert_eq!(err.path, key);
        let text = err.to_string();
        assert!(text.contains("a.rhai → b.rhai → a.rhai"), "{text}");
    }

    #[test]
    fn threads_compiling_modules_that_import_each_other_do_not_deadlock() {
        let (_dir, registry, mut engine) = site(&[
            (
                "modules/a.rhai",
                "both_started();\nimport \"b\" as b;\nfn f() { 1 }",
            ),
            (
                "modules/b.rhai",
                "both_started();\nimport \"a\" as a;\nfn g() { 1 }",
            ),
        ]);
        // Each thread starts compiling its own module before either imports the other.
        let barrier = Arc::new(std::sync::Barrier::new(2));
        engine.register_fn("both_started", move || {
            barrier.wait();
        });
        let keys = [
            registry.key_for("a", None).unwrap(),
            registry.key_for("b", None).unwrap(),
        ];
        let errors: Vec<String> = std::thread::scope(|s| {
            let handles: Vec<_> = keys
                .iter()
                .map(|key| s.spawn(|| registry.get(&engine, key).unwrap_err().to_string()))
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        for err in &errors {
            assert!(err.contains("loop: "), "{err}");
        }
        assert_eq!(registry.compile_count(), 2);
    }

    #[test]
    fn syntax_error_names_file_and_line() {
        let (_dir, registry, engine) = site(&[("modules/bad.rhai", "let x = 1;\nlet y = ;\n")]);
        let key = registry.key_for("bad", None).unwrap();
        let err = registry.get(&engine, &key).unwrap_err();
        assert_eq!(err.path, key);
        match &err.kind {
            ErrorKind::Script(e) => assert_eq!(e.location.unwrap().line, 2),
            other => panic!("{other:?}"),
        }
        assert_eq!(registry.get(&engine, &key).unwrap_err().path, key);
        assert_eq!(registry.compile_count(), 1);
    }

    #[test]
    fn missing_import_says_where_it_looked() {
        let (dir, _registry, engine) = site(&[]);
        let err = engine
            .eval::<i64>(r#"import "nope" as n; 1"#)
            .unwrap_err()
            .to_string();
        let modules = dir.path().join("modules").display().to_string();
        assert!(err.contains(&modules), "{err}");
    }

    #[test]
    fn module_top_level_code_runs_once() {
        let (_dir, registry, engine) = site(&[("modules/n.rhai", "export const N = 1;")]);
        for _ in 0..3 {
            let n = engine.eval::<i64>(r#"import "n" as n; n::N"#).unwrap();
            assert_eq!(n, 1);
        }
        assert_eq!(registry.compile_count(), 1);
    }

    #[test]
    fn sources_are_the_compiled_modules_text() {
        let (_dir, registry, engine) = site(&[
            ("modules/a.rhai", "fn a() { 1 }"),
            ("modules/b.rhai", "fn b() { 2 }"),
        ]);
        for name in ["b", "a"] {
            let key = registry.key_for(name, None).unwrap();
            registry.get(&engine, &key).unwrap();
        }
        assert_eq!(registry.sources(), ["fn a() { 1 }", "fn b() { 2 }"]);
    }
}
