//! Finds and compiles each module file once per build, and serves Rhai's `import` from that cache.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock};
use std::thread::ThreadId;

use rhai::{Engine, EvalAltResult, Module, Position, Shared};

use super::lookup::{self, Kind, LookupError, Roots};
use super::own_lookups::{self, Inserts};
use super::{IncludeFiles, ScriptError, file_span, parse_message};
use crate::error::{Error, ErrorKind};
use crate::incremental::record;

type Compiled = Result<Shared<Module>, Error>;

/// The build's module cache, shared by every thread rendering with the engine it's installed in.
/// Cloning shares the same cache.
#[derive(Clone)]
pub(crate) struct ModuleRegistry(Arc<Inner>);

struct Inner {
    roots: Roots,
    /// Each root as given, with its canonical form.
    real_roots: Vec<(PathBuf, PathBuf)>,
    /// Every module compiled is added, so helpers called from one attribute their output to its file and line.
    files: IncludeFiles,
    state: Mutex<State>,
    /// The site's and the theme's `modules/` files that compiled, by the path `providers` shows, made on the first
    /// call to `providers` so a build without a missing function never makes it.
    shared: OnceLock<Vec<(Provider, Shared<Module>)>>,
    /// What `methods` gives.
    methods: RwLock<Arc<HashSet<String>>>,
    /// The typed methods `scan_methods` read in each file, by canonical path, or `None` before it runs.
    scanned: RwLock<Option<HashMap<PathBuf, HashSet<String>>>>,
    /// The modules that failed while the site loaded, whose errors the load reported.
    failed_at_load: RwLock<HashSet<PathBuf>>,
    compiles: AtomicUsize,
    /// Called by `get` between its bookkeeping and the compile or wait, with whether this thread owns the compile.
    #[cfg(test)]
    hook: OnceLock<Hook>,
}

/// A shared module that has a function a page called.
#[derive(Debug, Clone)]
pub(crate) struct Provider {
    /// Relative to the site root, with `/` separators.
    pub path: PathBuf,
    /// The name a `modules` list gives it: its path under `modules/` without `.rhai`.
    pub name: String,
}

#[cfg(test)]
type Hook = Box<dyn Fn(&Path, bool) + Send + Sync>;

#[derive(Default)]
struct State {
    cells: HashMap<PathBuf, Arc<OnceLock<Compiled>>>,
    /// The source of each module that compiled, by path, so listing them is in a stable order.
    sources: BTreeMap<PathBuf, String>,
    /// The modules each thread is compiling, outermost first.
    stacks: HashMap<ThreadId, Vec<PathBuf>>,
    /// The module each thread is waiting on another thread to compile.
    waiting: HashMap<ThreadId, PathBuf>,
    /// Modules whose compile imported one already marked as failed at load.
    reach_failed: HashSet<PathBuf>,
    /// Modules that failed on their own account, not through another failed module or an import loop, since the
    /// last `seal_load_failures`.
    failed_at_render: HashSet<PathBuf>,
    /// The error of each module in `failed_at_render` that a script reached since the last `take_render_failures`.
    render_failures: BTreeMap<PathBuf, Error>,
    /// Modules that failed after running into an import loop, so a module importing one ran into it too, whichever
    /// thread compiled it and whenever.
    cycled: HashSet<PathBuf>,
    /// The modules each module imported while it compiled, by key.
    imports: HashMap<PathBuf, BTreeSet<PathBuf>>,
    /// What each module's top-level code resolved while it compiled (a `load_data` file, an include), with what
    /// the modules it imported resolved, so every page that imports it records the same.
    deps: HashMap<PathBuf, record::Deps>,
}

thread_local! {
    /// Whether the module this thread is compiling ran into an import loop, directly or through modules it imports.
    static CYCLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

thread_local! {
    /// Whether this thread's script imported a module whose error is reported on its own, one that failed at load or
    /// earlier in the render, directly or through other modules, since the innermost [`watch_failed_modules`] began.
    static REACHED_FAILED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` and says whether it imported a module whose error is reported on its own, one that failed at load or
/// during the render, directly or through other modules.
/// What `f` imports doesn't count toward an enclosing watch.
pub(crate) fn watch_failed_modules<R>(f: impl FnOnce() -> R) -> (R, bool) {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            REACHED_FAILED.with(|r| r.set(self.0));
        }
    }
    let _restore = Restore(REACHED_FAILED.with(|r| r.replace(false)));
    let result = f();
    (result, REACHED_FAILED.with(std::cell::Cell::get))
}

/// Notes, for the innermost [`watch_failed_modules`], that a module whose error is reported on its own was reached.
pub(crate) fn note_reached_failed() {
    REACHED_FAILED.with(|r| r.set(true));
}

/// Runs `f`, one block or script, and lets a failed module it reached count toward the enclosing watch only when
/// `f` fails, so a failure the script caught doesn't hide the page's later errors.
pub(crate) fn failing_on_failed_modules<T, E>(f: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
    let (result, reached) = watch_failed_modules(f);
    if reached && result.is_err() {
        note_reached_failed();
    }
    result
}

impl State {
    /// Notes, for the module this thread is compiling, that importing `key` ran into a loop if compiling it did.
    fn note_cycled(&self, key: &Path) {
        if self.cycled.contains(key) {
            CYCLED.with(|c| c.set(true));
        }
    }

    fn cycle(&self, me: ThreadId, key: &Path) -> Option<Vec<PathBuf>> {
        cycle(&self.stacks, &self.waiting, me, &key.to_path_buf())
    }
}

/// The chain that would loop if `me` waited for `key`, or `None` when waiting is safe, given what each thread is
/// computing (`stacks`, outermost first) and what each is waiting on another thread for (`waiting`).
/// The chain ends with the key it starts with.
/// It may run through other threads: a thread compiling `a` waits for `b`, which another thread is compiling and
/// which imports `a`; waiting there would deadlock both.
pub(crate) fn cycle<K: PartialEq + Clone>(
    stacks: &HashMap<ThreadId, Vec<K>>,
    waiting: &HashMap<ThreadId, K>,
    me: ThreadId,
    key: &K,
) -> Option<Vec<K>> {
    let mine = stacks.get(&me).map_or(&[][..], Vec::as_slice);
    if let Some(i) = mine.iter().position(|k| k == key) {
        let mut chain = mine[i..].to_vec();
        chain.push(key.clone());
        return Some(chain);
    }
    let mut chain = mine.to_vec();
    let mut target = key;
    for _ in 0..stacks.len() {
        let (thread, stack) = stacks
            .iter()
            .find(|(t, s)| **t != me && s.iter().any(|k| k == target))?;
        let i = stack.iter().position(|k| k == target)?;
        chain.extend_from_slice(&stack[i..]);
        let next = waiting.get(thread)?;
        if let Some(j) = mine.iter().position(|k| k == next) {
            chain.push(next.clone());
            return Some(chain.split_off(j));
        }
        target = next;
    }
    None
}

/// `chain`, which ends with the key it starts with, turned to start and end at its smallest key, so the loop reads
/// the same whichever key was asked for first.
pub(crate) fn from_smallest<K: Ord>(chain: &[K]) -> Vec<&K> {
    let ring = &chain[..chain.len().saturating_sub(1)];
    let start = (0..ring.len()).min_by_key(|&i| &ring[i]).unwrap_or(0);
    ring[start..]
        .iter()
        .chain(&ring[..start])
        .chain(ring.get(start))
        .collect()
}

thread_local! {
    /// The modules whose top-level code this thread is running, innermost last, as the site names them.
    static LOADING: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The module whose top-level code is running on this thread, if any.
/// `include()` refuses to run then: the include registry's waits and this registry's can't see each other, so an
/// include that imports the module back would deadlock across threads.
pub(crate) fn loading() -> Option<PathBuf> {
    LOADING.with(|l| l.borrow().last().cloned())
}

/// Marks a module's top-level code as running on this thread until dropped.
struct Loading;

impl Loading {
    fn enter(shown: &Path) -> Self {
        LOADING.with(|l| l.borrow_mut().push(shown.to_path_buf()));
        Self
    }
}

impl Drop for Loading {
    fn drop(&mut self) {
        LOADING.with(|l| l.borrow_mut().pop());
    }
}

/// Undoes `get`'s bookkeeping however it returns.
/// If the owner unwinds before setting the cell, it fails the cell so waiting threads don't block forever.
struct Cleanup<'a> {
    registry: &'a ModuleRegistry,
    cell: &'a OnceLock<Compiled>,
    key: &'a Path,
    me: ThreadId,
    owner: bool,
}

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        if self.owner && self.cell.get().is_none() {
            let _ = self.cell.set(Err(Error::new(
                self.registry.shown(self.key),
                ErrorKind::Script(Box::new(ScriptError {
                    message: "compiling this module stopped unexpectedly".to_string(),
                    location: None,
                    stack: Vec::new(),
                    pages: Vec::new(),
                })),
            )));
        }
        let mut state = self.registry.lock();
        if self.owner {
            if let Some(stack) = state.stacks.get_mut(&self.me) {
                stack.pop();
                if stack.is_empty() {
                    state.stacks.remove(&self.me);
                }
            }
        } else {
            state.waiting.remove(&self.me);
        }
    }
}

impl ModuleRegistry {
    pub(crate) fn new(roots: Roots, files: IncludeFiles) -> Self {
        let real_roots = roots.real_roots();
        Self(Arc::new(Inner {
            roots,
            real_roots,
            files,
            state: Mutex::default(),
            shared: OnceLock::new(),
            methods: RwLock::default(),
            scanned: RwLock::default(),
            failed_at_load: RwLock::default(),
            compiles: AtomicUsize::new(0),
            #[cfg(test)]
            hook: OnceLock::new(),
        }))
    }

    /// The file a module name refers to, which is the key `get` takes.
    pub(crate) fn key_for(&self, name: &str, from: Option<&Path>) -> Result<PathBuf, LookupError> {
        lookup::find(&self.0.roots, Kind::Module, name, from)
    }

    /// `path` when it's a key as this registry gives them, which is how a block imports the modules its page binds:
    /// one already asked for, or a canonical `.rhai` file that a `./` name could reach in the site or a bare name
    /// could reach in the theme's `modules/`.
    /// `None` sends anything else, other absolute paths included, through the normal lookup, which refuses them.
    fn known_key(&self, path: &str) -> Option<PathBuf> {
        let path = Path::new(path);
        if !path.is_absolute() {
            return None;
        }
        if self.lock().cells.contains_key(path) {
            return Some(path.to_path_buf());
        }
        let roots = &self.0.roots;
        let real = path.canonicalize().ok()?;
        let fits = real == path
            && real.is_file()
            && real
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("rhai"))
            && std::iter::once(roots.site.clone())
                .chain(roots.theme.as_ref().map(|t| t.join("modules")))
                .filter_map(|dir| dir.canonicalize().ok())
                .any(|dir| real.starts_with(dir));
        fits.then_some(real)
    }

    /// The module compiled from `key`, compiling it on first use.
    /// The first thread to ask compiles it; the others wait for that result.
    pub(crate) fn get(&self, engine: &Engine, key: &Path) -> Compiled {
        let me = std::thread::current().id();
        let (cell, owner) = {
            let mut state = self.lock();
            // A module imported while another compiles on this thread is one of that module's imports.
            if let Some(parent) = state.stacks.get(&me).and_then(|s| s.last()).cloned() {
                state
                    .imports
                    .entry(parent)
                    .or_default()
                    .insert(key.to_path_buf());
            }
            if let Some(done) = state.cells.get(key).and_then(|c| c.get()) {
                state.note_cycled(key);
                return done.clone();
            }
            if let Some(chain) = state.cycle(me, key) {
                CYCLED.with(|c| c.set(true));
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
        let _cleanup = Cleanup {
            registry: self,
            cell: &cell,
            key,
            me,
            owner,
        };
        #[cfg(test)]
        if let Some(hook) = self.0.hook.get() {
            hook(key, owner);
        }
        // Only the thread whose stack holds `key` compiles it, so the cycle check above sees every import in progress.
        if owner {
            let outer_cycled = CYCLED.with(|c| c.replace(false));
            let ((result, reached), deps) =
                record::capture(|| watch_failed_modules(|| self.compile(engine, key)));
            let cycled = CYCLED.with(|c| c.replace(outer_cycled || c.get()));
            // Recorded before the cell is set, so a thread waiting on it sees this once it wakes.
            let mut state = self.lock();
            if cycled && result.is_err() {
                state.cycled.insert(key.to_path_buf());
            }
            if deps != record::Deps::default() {
                state.deps.insert(key.to_path_buf(), deps);
            }
            if reached {
                state.reach_failed.insert(key.to_path_buf());
            } else if result.is_err() && !cycled {
                // A loop's error depends on which of its modules was asked for first, so each importer reports it.
                state.failed_at_render.insert(key.to_path_buf());
            }
            drop(state);
            let _ = cell.set(result.clone());
            result
        } else {
            let result = cell.wait().clone();
            self.lock().note_cycled(key);
            result
        }
    }

    /// Marks every module that has failed so far as failed at load, once its error has been reported.
    pub(crate) fn seal_load_failures(&self) {
        let mut state = self.lock();
        state.failed_at_render.clear();
        state.render_failures.clear();
        let failed = state
            .cells
            .iter()
            .filter(|(_, cell)| matches!(cell.get(), Some(Err(_))))
            .map(|(key, _)| key.clone())
            .collect();
        drop(state);
        *self
            .0
            .failed_at_load
            .write()
            .unwrap_or_else(PoisonError::into_inner) = failed;
    }

    /// Whether the module at `key` failed while the site loaded.
    pub(crate) fn failed_at_load(&self, key: &Path) -> bool {
        self.0
            .failed_at_load
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(key)
    }

    /// Whether importing the module at `key`, which failed with `err`, means a module whose error is reported on its
    /// own was reached: one that failed at load, or one that failed during the render, whose error is kept for
    /// `take_render_failures`.
    fn reaches_failed(&self, key: &Path, err: &Error) -> bool {
        if self.failed_at_load(key) {
            return true;
        }
        let mut state = self.lock();
        if state.failed_at_render.contains(key) {
            state
                .render_failures
                .entry(key.to_path_buf())
                .or_insert_with(|| err.clone());
            return true;
        }
        state.reach_failed.contains(key)
    }

    /// `keys` and every module they import, directly or through others, as far as their compiles found.
    pub(crate) fn import_closure(
        &self,
        keys: impl IntoIterator<Item = PathBuf>,
    ) -> BTreeSet<PathBuf> {
        let state = self.lock();
        let mut seen = BTreeSet::new();
        let mut todo: Vec<PathBuf> = keys.into_iter().collect();
        while let Some(key) = todo.pop() {
            if let Some(imports) = state.imports.get(&key) {
                todo.extend(imports.iter().filter(|k| !seen.contains(*k)).cloned());
            }
            seen.insert(key);
        }
        seen
    }

    /// Whether `key` is a module this registry was asked for.
    pub(crate) fn is_module(&self, key: &Path) -> bool {
        self.lock().cells.contains_key(key)
    }

    /// One error for each module that failed during the render and that a script reached since the last call, in
    /// path order.
    pub(crate) fn take_render_failures(&self) -> Vec<Error> {
        std::mem::take(&mut self.lock().render_failures)
            .into_values()
            .collect()
    }

    /// `key`, which is canonical, under its root as the site gave it, so a message names the file the way the site's
    /// other files are named.
    pub(crate) fn shown(&self, key: &Path) -> PathBuf {
        self.0
            .real_roots
            .iter()
            .find_map(|(given, real)| Some(given.join(key.strip_prefix(real).ok()?)))
            .unwrap_or_else(|| key.to_path_buf())
    }

    /// `path` relative to the site root as given, with `/` separators, or whole when it's outside the site.
    pub(crate) fn site_relative(&self, path: &Path) -> String {
        match path.strip_prefix(&self.0.roots.site) {
            Ok(rest) => rest
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/"),
            Err(_) => path.display().to_string(),
        }
    }

    pub(crate) fn site_root(&self) -> &Path {
        &self.0.roots.site
    }

    /// The site's and the theme's `modules/` files that export a public function `name` taking `arity` arguments,
    /// sorted by path.
    /// Only modules already compiled count; `load_modules` compiles every one of them.
    pub(crate) fn providers(&self, name: &str, arity: usize) -> Vec<Provider> {
        self.0
            .shared
            .get_or_init(|| self.shared_modules())
            .iter()
            .filter(|(_, module)| {
                module
                    .get_script_fn(name, arity)
                    .is_some_and(|f| f.access == rhai::FnAccess::Public)
            })
            .map(|(provider, _)| provider.clone())
            .collect()
    }

    fn shared_modules(&self) -> Vec<(Provider, Shared<Module>)> {
        let roots = &self.0.roots;
        let site_dir = roots.site.join("modules").canonicalize().ok();
        let dirs: Vec<PathBuf> = site_dir
            .iter()
            .cloned()
            .chain(
                roots
                    .theme
                    .as_ref()
                    .and_then(|root| root.join("modules").canonicalize().ok()),
            )
            .collect();
        let state = self.lock();
        let found: Vec<_> = state
            .cells
            .iter()
            .filter_map(|(key, cell)| {
                let rest = dirs.iter().find_map(|d| key.strip_prefix(d).ok())?;
                let Some(Ok(module)) = cell.get() else {
                    return None;
                };
                let name = rest
                    .with_extension("")
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                let from_site = site_dir.as_ref().is_some_and(|d| key.starts_with(d));
                let provider = Provider {
                    path: PathBuf::from(self.site_relative(&self.shown(key))),
                    name,
                };
                Some((from_site, provider, module.clone()))
            })
            .collect::<Vec<_>>();
        // A theme module that a site module of the same name overrides isn't a second provider.
        let overriding: Vec<String> = found
            .iter()
            .filter(|(from_site, ..)| *from_site)
            .map(|(_, provider, _)| provider.name.clone())
            .collect();
        let mut found: Vec<_> = found
            .into_iter()
            .filter(|(from_site, provider, _)| *from_site || !overriding.contains(&provider.name))
            .map(|(_, provider, module)| (provider, module))
            .collect();
        found.sort_by(|a, b| a.0.path.cmp(&b.0.path));
        found
    }

    /// The name of every typed method, such as `fn map.name()`, in a `.rhai` file a module can be loaded from, as of
    /// the last `scan_methods`.
    /// Rhai puts a module's typed methods, unlike its other functions, where code importing the module calls them on
    /// a value without the module's name, with `this` bound to the value.
    pub(crate) fn methods(&self) -> Arc<HashSet<String>> {
        self.0
            .methods
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Reads what `methods` gives from the site's folder, the folder `content/` links to, and the site's and the
    /// theme's `modules/`, passing over what `ignore` matches, which no module can be loaded from, and a build's
    /// output and cache.
    /// It follows symlinks, as loading a module does.
    pub(crate) fn scan_methods(&self, engine: &Engine) {
        let roots = &self.0.roots;
        let cache = crate::incremental::cache_dir(&roots.site);
        let keeps = |e: &walkdir::DirEntry| {
            roots.ignore.ignores_at(&roots.site, e.path()).is_none()
                && !(e.file_type().is_dir()
                    && (e.path() == cache || crate::output::is_build_output(e.path())))
        };
        let mut scanned: HashMap<PathBuf, HashSet<String>> = HashMap::new();
        for path in [
            Some(roots.site.clone()),
            Some(roots.site.join("content")),
            Some(roots.site.join("modules")),
            roots.theme.as_ref().map(|t| t.join("modules")),
        ]
        .into_iter()
        .flatten()
        .flat_map(|dir| {
            walkdir::WalkDir::new(dir)
                .follow_links(true)
                .into_iter()
                .filter_entry(keeps)
        })
        .flatten()
        .filter(|e| {
            e.file_type().is_file()
                && e.path()
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("rhai"))
        })
        .map(|e| e.into_path())
        {
            let (Ok(source), Ok(real)) = (std::fs::read_to_string(&path), path.canonicalize())
            else {
                continue;
            };
            scanned
                .entry(real)
                .or_default()
                .extend(typed_methods(engine, &source));
        }
        let found = scanned.values().flatten().cloned().collect();
        *self
            .0
            .methods
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Arc::new(found);
        *self
            .0
            .scanned
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(scanned);
    }

    /// The typed methods of `source`, the module at `key` being compiled, that `scan_methods` didn't read in its file,
    /// which means the file changed since: what blocks decided about sharing data didn't count them.
    /// Without a scan, they're added to `methods` instead.
    fn unscanned_methods(&self, engine: &Engine, key: &Path, source: &str) -> Vec<String> {
        let mut found = typed_methods(engine, source);
        if let Some(scanned) = &*self
            .0
            .scanned
            .read()
            .unwrap_or_else(PoisonError::into_inner)
        {
            let read = scanned.get(key);
            found.retain(|m| !read.is_some_and(|r| r.contains(m)));
            found.sort();
            found.dedup();
            return found;
        }
        if found.iter().all(|m| self.methods().contains(m)) {
            return Vec::new();
        }
        let mut methods = self
            .0
            .methods
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let mut grown = HashSet::clone(&methods);
        grown.extend(found);
        *methods = Arc::new(grown);
        Vec::new()
    }

    /// Whether the source of any module compiled so far contains `word`.
    pub(crate) fn mention(&self, word: &str) -> bool {
        self.lock().sources.values().any(|s| s.contains(word))
    }

    /// The source of the compiled module that `file`, as a frame names it, is.
    pub(crate) fn source_of(&self, file: &Path) -> Option<String> {
        let state = self.lock();
        state
            .sources
            .iter()
            .find(|(key, _)| self.shown(key) == file)
            .map(|(_, src)| src.clone())
    }

    /// The source of every module compiled so far, in path order.
    #[cfg(test)]
    pub(crate) fn sources(&self) -> Vec<String> {
        self.lock().sources.values().cloned().collect()
    }

    #[cfg(test)]
    fn set_hook(&self, hook: Hook) {
        assert!(self.0.hook.set(hook).is_ok(), "hook already set");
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
        let shown = self.shown(key);
        let fail = |message: String, pos: Position| {
            Error::new(
                &shown,
                ErrorKind::Script(Box::new(ScriptError {
                    message,
                    location: file_span(pos),
                    stack: Vec::new(),
                    pages: Vec::new(),
                })),
            )
        };
        let src = std::fs::read_to_string(key).map_err(|e| Error::new(&shown, e))?;
        // Frames, `raw` origins and `asset()` misses name the file by this source, and `./` imports inside the
        // module resolve against it.
        let source = shown.display().to_string();
        if let Ok(mut files) = self.0.files.write() {
            files.insert(source.clone(), Inserts::default());
        }
        let ast = engine
            .compile(&src)
            .map_err(|e| fail(parse_message(&e), e.position()))?;
        let unscanned = self.unscanned_methods(engine, key, &src);
        if !unscanned.is_empty() {
            let names = unscanned
                .iter()
                .map(|m| format!("`{m}`"))
                .collect::<Vec<_>>()
                .join(", ");
            let noun = if unscanned.len() == 1 {
                "method"
            } else {
                "methods"
            };
            return Err(fail(
                format!(
                    "the module changed during the build: it now defines the typed {noun} {names}, which the \
                     build didn't read when it started; the next rebuild loads it fresh"
                ),
                Position::NONE,
            ));
        }
        // The module runs with its public functions starting by the import that gives each call its own lookups.
        let (own, inserts) = own_lookups::with_own_lookups(&src, &ast);
        let mut ast = engine
            .compile(&own)
            .map_err(|e| fail(parse_message(&e), e.position()))?;
        if let Ok(mut files) = self.0.files.write() {
            files.insert(source.clone(), inserts.clone());
        }
        ast.set_source(source);
        let _loading = Loading::enter(&shown);
        let module =
            Module::eval_ast_as_new(rhai::Scope::new(), &ast, engine).map_err(|mut e| {
                let pos = e.take_position();
                let pos = match (pos.line(), pos.position()) {
                    (Some(line), Some(column)) => Position::new(
                        line as u16,
                        own_lookups::place(&inserts, line, column) as u16,
                    ),
                    _ => pos,
                };
                fail(e.to_string(), pos)
            })?;
        self.lock().sources.insert(key.to_path_buf(), src);
        Ok(module.into())
    }

    /// `chain` ends with the module it starts with.
    fn cycle_error(&self, key: &Path, chain: &[PathBuf]) -> Error {
        let chain = from_smallest(chain)
            .into_iter()
            .map(|p| self.short(p))
            .collect::<Vec<_>>()
            .join(" → ");
        Error::new(
            self.shown(key),
            ErrorKind::Script(Box::new(ScriptError {
                message: format!("modules import each other in a loop: {chain}"),
                location: None,
                stack: Vec::new(),
                pages: Vec::new(),
            })),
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
            None => self.site_relative(&self.shown(path)),
        }
    }

    /// Moves each frame in a module back to where the module's file has it.
    pub(crate) fn place_frames(&self, stack: &mut [super::Frame]) {
        let Ok(files) = self.0.files.read() else {
            return;
        };
        for frame in stack {
            if let Some(inserts) = files.get(&*frame.file.to_string_lossy()) {
                frame.column = own_lookups::place(inserts, frame.line, frame.column);
            }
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
        if path == own_lookups::PATH {
            return Ok(own_lookups::module());
        }
        let from = source.filter(|s| !s.is_empty()).map(Path::new);
        let key = match self.known_key(path) {
            Some(key) => key,
            None => self.key_for(path, from).map_err(|e| in_module(e.0))?,
        };
        record::note_file(&key);
        let got = self.get(engine, &key);
        if record::recording()
            && let Some(deps) = self.lock().deps.get(&key)
        {
            record::merge(deps);
        }
        got.map_err(|e| {
            if self.reaches_failed(&key, &e) {
                note_reached_failed();
                record::note_failed();
            }
            in_module(format!("{}: {}", self.site_relative(&e.path), e.kind))
        })
    }
}

/// The names of the typed methods `source` defines, from Rhai's lexer, so comments and strings don't count.
fn typed_methods(engine: &Engine, source: &str) -> Vec<String> {
    use rhai::Token;
    let tokens = super::lexed(engine, source);
    tokens
        .windows(4)
        .filter_map(|w| match w {
            [
                (Token::Fn, _),
                _,
                (Token::Period, _),
                (Token::Identifier(name), _),
            ] => Some(name.to_string()),
            _ => None,
        })
        .collect()
}

/// `text` as a Rhai string literal.
pub(crate) fn string_literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use assert_fs::TempDir;
    use assert_fs::prelude::*;

    use super::*;
    use crate::error::ErrorKind;
    use crate::ignore::Ignore;

    fn site(files: &[(&str, &str)]) -> (TempDir, ModuleRegistry, rhai::Engine) {
        let dir = TempDir::new().unwrap();
        for (path, src) in files {
            dir.child(path).write_str(src).unwrap();
        }
        let registry = ModuleRegistry::new(
            Roots {
                site: dir.path().to_path_buf(),
                theme: None,
                ignore: Default::default(),
            },
            IncludeFiles::default(),
        );
        let mut engine = rhai::Engine::new();
        engine.set_module_resolver(registry.clone());
        (dir, registry, engine)
    }

    #[test]
    fn methods_are_the_typed_ones_any_module_file_defines() {
        let (dir, _, engine) = site(&[
            (
                "modules/m.rhai",
                "fn map.poke() { this.seen = 1 }\nfn plain() {}\n// fn map.said() {}\n",
            ),
            (
                "modules/deep/n.rhai",
                "private fn \"Html\".mark(x) { x }\nlet s = \"fn map.quoted()\";\n",
            ),
            (
                "content/blog/near.rhai",
                "fn array.tally() { this.len() }\n",
            ),
            ("theme/modules/t.rhai", "fn string.shout() { this }\n"),
        ]);
        let registry = ModuleRegistry::new(
            Roots {
                site: dir.path().to_path_buf(),
                theme: Some(dir.path().join("theme")),
                ignore: Default::default(),
            },
            IncludeFiles::default(),
        );
        registry.scan_methods(&engine);
        let mut found: Vec<_> = registry.methods().iter().cloned().collect();
        found.sort();
        assert_eq!(found, ["mark", "poke", "shout", "tally"]);
    }

    #[test]
    fn methods_skip_ignored_paths_and_build_output() {
        let (dir, _, engine) = site(&[
            ("modules/m.rhai", "fn map.poke() {}"),
            ("lib/keep.rhai", "fn map.kept() {}"),
            ("content/blog/near.rhai", "fn array.tally() {}"),
            ("content/wip/w.rhai", "fn map.drafted() {}"),
            ("vendor/v.rhai", "fn map.vended() {}"),
            ("node_modules/x/n.rhai", "fn map.packaged() {}"),
            ("dist/d.rhai", "fn map.built() {}"),
            (".dist.reuben-output", "1"),
            ("public/p.rhai", "fn map.published() {}"),
            ("public/.reuben-output", ""),
            (".dist.reuben-old/o.rhai", "fn map.replaced() {}"),
            (".dist.reuben-staging/s.rhai", "fn map.staged() {}"),
            (".reuben-cache/c.rhai", "fn map.cached() {}"),
        ]);
        let ignore = ["vendor", "node_modules", "content/wip"].map(String::from);
        let registry = ModuleRegistry::new(
            Roots {
                site: dir.path().to_path_buf(),
                theme: None,
                ignore: Ignore::new(&ignore).unwrap(),
            },
            IncludeFiles::default(),
        );
        registry.scan_methods(&engine);
        let mut found: Vec<_> = registry.methods().iter().cloned().collect();
        found.sort();
        assert_eq!(found, ["kept", "poke", "tally"]);
    }

    #[test]
    fn a_module_whose_typed_methods_changed_since_the_scan_fails_to_compile() {
        let (dir, registry, engine) = site(&[
            ("content/lib.rhai", "fn map.poke() {}"),
            ("content/same.rhai", "fn map.tap() {}"),
        ]);
        registry.scan_methods(&engine);
        dir.child("content/lib.rhai")
            .write_str("fn map.prod() {}")
            .unwrap();
        let from = dir.path().join("content/page.md");
        let key = registry.key_for("./lib", Some(&from)).unwrap();
        let err = registry.get(&engine, &key).unwrap_err().to_string();
        assert!(err.contains("changed during the build"), "{err}");
        assert!(err.contains("`prod`"), "{err}");
        let mut found: Vec<_> = registry.methods().iter().cloned().collect();
        found.sort();
        assert_eq!(found, ["poke", "tap"]);

        let same = registry.key_for("./same", Some(&from)).unwrap();
        registry.get(&engine, &same).unwrap();
    }

    #[test]
    fn a_module_that_only_lost_typed_methods_since_the_scan_still_compiles() {
        let (dir, registry, engine) =
            site(&[("content/lib.rhai", "fn map.poke() {}\nfn map.prod() {}")]);
        registry.scan_methods(&engine);
        dir.child("content/lib.rhai")
            .write_str("fn map.poke() {}")
            .unwrap();
        let from = dir.path().join("content/page.md");
        let key = registry.key_for("./lib", Some(&from)).unwrap();
        registry.get(&engine, &key).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn methods_cover_a_module_file_reached_through_a_symlink() {
        let (dir, registry, engine) = site(&[("shared/lib.rhai", "fn map.poke() {}")]);
        dir.child("content").create_dir_all().unwrap();
        std::os::unix::fs::symlink(
            dir.path().join("shared/lib.rhai"),
            dir.path().join("content/lib.rhai"),
        )
        .unwrap();
        // Only the link is where the scan looks.
        let ignore = ["shared"].map(String::from);
        let registry = ModuleRegistry::new(
            Roots {
                site: dir.path().to_path_buf(),
                theme: None,
                ignore: Ignore::new(&ignore).unwrap(),
            },
            registry.0.files.clone(),
        );
        registry.scan_methods(&engine);
        assert!(registry.methods().contains("poke"));
        let from = dir.path().join("content/page.md");
        let key = registry.key_for("./lib", Some(&from)).unwrap();
        registry.get(&engine, &key).unwrap();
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
    fn import_of_a_key_inside_the_roots_resolves() {
        let (_dir, registry, engine) = site(&[
            ("modules/price.rhai", "fn double(x) { x * 2 }"),
            ("content/shop/disc.rhai", "fn half(x) { x / 2 }"),
        ]);
        let price = registry.key_for("price", None).unwrap();
        registry.get(&engine, &price).unwrap();
        let src = format!(
            "import {} as p; p::double(2)",
            string_literal(&price.to_string_lossy())
        );
        assert_eq!(engine.eval::<i64>(&src).unwrap(), 4);

        let from = registry.0.roots.site.join("content/shop/page.md");
        let disc = registry.key_for("./disc", Some(&from)).unwrap();
        let src = format!(
            "import {} as d; d::half(8)",
            string_literal(&disc.to_string_lossy())
        );
        assert_eq!(engine.eval::<i64>(&src).unwrap(), 4);
    }

    #[test]
    fn import_of_an_absolute_path_outside_the_roots_is_refused() {
        let (_dir, _registry, engine) = site(&[]);
        let outside = TempDir::new().unwrap();
        outside.child("m.rhai").write_str("fn f() { 1 }").unwrap();
        let file = outside.path().join("m.rhai").canonicalize().unwrap();
        for path in [file.clone(), file.with_extension("")] {
            let src = format!(
                "import {} as m; m::f()",
                string_literal(&path.to_string_lossy())
            );
            let err = engine.eval::<i64>(&src).unwrap_err().to_string();
            assert!(err.contains("isn't a module name"), "{err}");
        }
    }

    #[test]
    fn string_literal_escapes_quotes_and_backslashes() {
        let src = string_literal("a\\b\"c\nd");
        assert_eq!(src, r#""a\\b\"c\nd""#);
        let n = rhai::Engine::new().eval::<String>(&src).unwrap();
        assert_eq!(n, "a\\b\"c\nd");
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
        let (dir, registry, engine) = site(&[
            ("modules/a.rhai", "import \"b\" as b;\nfn f() { b::g() }"),
            ("modules/b.rhai", "import \"a\" as a;\nfn g() { 1 }"),
        ]);
        let key = registry.key_for("a", None).unwrap();
        let err = registry.get(&engine, &key).unwrap_err();
        assert_eq!(err.path, dir.path().join("modules/a.rhai"));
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
    fn waiter_arriving_before_the_owner_still_reports_the_cycle() {
        let (_dir, registry, engine) = site(&[
            ("modules/a.rhai", "import \"b\" as b;\nfn f() { 1 }"),
            ("modules/b.rhai", "import \"a\" as a;\nfn g() { 1 }"),
        ]);
        let a = registry.key_for("a", None).unwrap();
        // The first two requests for `a` meet; the owner then stalls so the waiter goes first.
        let barrier = std::sync::Barrier::new(2);
        let met = AtomicUsize::new(0);
        let hook_key = a.clone();
        let hook = move |key: &Path, owner: bool| {
            if key == hook_key && met.fetch_add(1, Ordering::SeqCst) < 2 {
                barrier.wait();
                if owner {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        };
        registry.set_hook(Box::new(hook));
        let errors: Vec<String> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..2)
                .map(|_| s.spawn(|| registry.get(&engine, &a).unwrap_err().to_string()))
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        for err in &errors {
            assert_eq!(chain_of(err), "a.rhai → b.rhai → a.rhai", "{err}");
        }
        assert_eq!(registry.compile_count(), 2);
    }

    /// The loop named in a cycle error, wherever it sits among the wrapping import errors.
    fn chain_of(err: &str) -> &str {
        let start = err.find("loop: ").expect(err) + "loop: ".len();
        err[start..].lines().next().unwrap()
    }

    const LOOP: [(&str, &str); 3] = [
        ("modules/a.rhai", "import \"b\" as b;\nfn f() { 1 }"),
        ("modules/b.rhai", "import \"c\" as c;\nfn g() { 1 }"),
        ("modules/c.rhai", "import \"a\" as a;\nfn h() { 1 }"),
    ];

    #[test]
    fn loop_chain_is_the_same_whichever_module_is_asked_first() {
        for first in ["a", "b", "c"] {
            let (_dir, registry, engine) = site(&LOOP);
            let key = registry.key_for(first, None).unwrap();
            let err = registry.get(&engine, &key).unwrap_err().to_string();
            assert_eq!(chain_of(&err), "a.rhai → b.rhai → c.rhai → a.rhai", "{err}");
            for other in ["a", "b", "c"] {
                let key = registry.key_for(other, None).unwrap();
                let err = registry.get(&engine, &key).unwrap_err().to_string();
                assert_eq!(chain_of(&err), "a.rhai → b.rhai → c.rhai → a.rhai", "{err}");
            }
        }
    }

    #[test]
    fn loop_chain_is_the_same_across_threads() {
        for _ in 0..20 {
            let (_dir, registry, engine) = site(&LOOP);
            let barrier = std::sync::Barrier::new(3);
            let errors: Vec<String> = std::thread::scope(|s| {
                let handles: Vec<_> = ["a", "b", "c"]
                    .map(|name| {
                        let (registry, engine, barrier) = (&registry, &engine, &barrier);
                        s.spawn(move || {
                            let key = registry.key_for(name, None).unwrap();
                            barrier.wait();
                            registry.get(engine, &key).unwrap_err().to_string()
                        })
                    })
                    .into_iter()
                    .collect();
                handles.into_iter().map(|h| h.join().unwrap()).collect()
            });
            for err in &errors {
                assert_eq!(chain_of(err), "a.rhai → b.rhai → c.rhai → a.rhai", "{err}");
            }
        }
    }

    #[test]
    fn syntax_error_names_file_and_line() {
        let (dir, registry, engine) = site(&[("modules/bad.rhai", "let x = 1;\nlet y = ;\n")]);
        let key = registry.key_for("bad", None).unwrap();
        let err = registry.get(&engine, &key).unwrap_err();
        // Named under the site root as given, not canonically, so diagnostics can show it relative to the site.
        let shown = dir.path().join("modules/bad.rhai");
        assert_eq!(err.path, shown);
        match &err.kind {
            ErrorKind::Script(e) => assert_eq!(e.location.unwrap().line, 2),
            other => panic!("{other:?}"),
        }
        assert_eq!(registry.get(&engine, &key).unwrap_err().path, shown);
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
