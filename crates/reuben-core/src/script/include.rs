//! `include(name)` and `include(name, map)`: render a Markdown or script include in a scope of its own.
//!
//! Each include file is read and parsed once per build, and rendered once for each distinct set of arguments.
//! The first thread to need a file or a render does the work; others wait for its result.
//! A render that fails is one error for the build, however many pages called it.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock};
use std::thread::ThreadId;

use rhai::{AST, Dynamic, Engine, EvalAltResult, Map, NativeCallContext, Position, Scope};

use super::collection::Collection;
use super::helpers::{fragment_config, render_fragment_with_headings};
use super::include_args::IncludeArgs;
use super::lookup::{self, Kind, Roots};
use super::missing;
use super::modules::{ModuleRegistry, cycle, from_smallest, string_literal};
use super::shared_data::PerThread;
use super::{
    Frame, Html, InInclude, SavedPosition, ScriptError, file_span, in_file, own_imports,
    parse_message, runtime_error, set_position, to_output,
};
use crate::blocks::{self, Block, BlockKind, Extracted};
use crate::config::MarkdownConfig;
use crate::doc::{Document, Node, NodeKind, Origin, Span};
use crate::error::{Error, ErrorKind};
use crate::incremental::record;
use crate::links::relative_links;
use crate::markdown;
use crate::splice::{self, Output};
use crate::template::Escape;

/// How deeply includes may nest. Only an include that includes itself with different arguments each time, and never
/// stops, gets this far: the same arguments again are a loop, reported as one.
const MAX_DEPTH: usize = 32;

/// An include file and the canonical form of the arguments it's rendered with.
type Key = (PathBuf, String);

/// One problem in an include: where in the file, if known, what, and the module calls it was raised in.
#[derive(Clone)]
struct Part {
    span: Option<Span>,
    message: String,
    stack: Vec<Frame>,
}

impl From<(Option<Span>, String)> for Part {
    fn from((span, message): (Option<Span>, String)) -> Self {
        Self {
            span,
            message,
            stack: Vec::new(),
        }
    }
}

/// An include file read and parsed, filled in by the first thread to need it.
type FileCell = Arc<OnceLock<Result<Arc<Parsed>, Part>>>;

/// How many times include files were read, parsed and rendered, for tests that check the caches.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IncludeStats {
    pub reads: usize,
    pub parses: usize,
    pub renders: usize,
}

/// An include file, read and parsed.
enum Parsed {
    Markdown {
        extracted: Extracted,
        doc: Document,
        /// Each block compiled, in block order.
        asts: Vec<Result<BlockAst, Part>>,
        /// Whether its blocks can run into a data race, so the include renders with copies from the start.
        can_race: bool,
    },
    Script {
        ast: AST,
        code: String,
        can_race: bool,
    },
}

/// A block of a Markdown include, compiled after the imports the blocks before it made.
struct BlockAst {
    ast: AST,
    /// How many characters of imports `code` starts with, before the block's own first line.
    prefix: usize,
    /// What was compiled: the imports, then the block.
    code: String,
}

/// Why a render failed: problems in the include itself, and the includes it called that failed.
/// An include that failed only because one it called did has no parts, and so no error of its own.
#[derive(Default)]
struct Failure {
    parts: Vec<Part>,
    causes: Vec<Arc<Entry>>,
}

impl Failure {
    fn own(part: impl Into<Part>) -> Self {
        Self {
            parts: vec![part.into()],
            causes: Vec::new(),
        }
    }

    fn absorb(&mut self, other: Failure) {
        self.parts.extend(other.parts);
        self.causes.extend(other.causes);
    }

    fn into_result(self) -> Result<(), Failure> {
        if self.parts.is_empty() && self.causes.is_empty() {
            Ok(())
        } else {
            Err(self)
        }
    }
}

/// One include rendered with one set of arguments, or a loop of includes.
struct Entry {
    /// The include file as the site names it, which is what its code runs under and where its error is reported.
    file: PathBuf,
    /// The file relative to its root, for messages.
    named: String,
    rendered: OnceLock<Result<Html, Failure>>,
    /// The failed includes its render called, directly or through others, whether or not its code caught the
    /// failure. Set before `rendered`, so every later use of this entry, rendered or cached, replays them.
    failed_calls: OnceLock<Vec<Arc<Entry>>>,
    /// The pages that reached this entry while it was failing, so its error can say who called it.
    callers: Mutex<BTreeSet<PathBuf>>,
    /// The render failed after reaching a module that failed at load, whose error explains it, so the entry reports
    /// none of its own and a script that uses it counts as reaching that module. Set before `rendered`.
    on_failed_module: AtomicBool,
    /// What the render resolved, for an incremental build to record against every page that uses the entry.
    /// Set before `rendered`.
    deps: OnceLock<record::Deps>,
}

impl Entry {
    /// Whether using this entry reaches a failed include: it failed, or its render called one that did.
    fn reaches_failure(&self) -> bool {
        matches!(self.rendered.get(), Some(Err(_)))
            || self
                .failed_calls
                .get()
                .is_some_and(|calls| !calls.is_empty())
    }

    /// Records `page` as a caller of this entry and of every failed include its render called.
    /// A render given up on after a data race takes back what it recorded.
    fn record(self: &Arc<Self>, page: &Path) {
        let new = lock(&self.callers).insert(page.to_path_buf());
        if new {
            let (entry, caller) = (self.clone(), page.to_path_buf());
            super::retry::on_give_up(move || {
                lock(&entry.callers).remove(&caller);
            });
            for call in self.failed_calls.get().into_iter().flatten() {
                call.record(page);
            }
        }
    }

    /// What went wrong, as one line naming the include, for a caller that isn't a page and so can't defer to the
    /// registry's report.
    fn describe(&self) -> String {
        match self.rendered.get() {
            Some(Err(failure)) if failure.parts.is_empty() => failure
                .causes
                .first()
                .map_or_else(String::new, |cause| cause.describe()),
            Some(Err(failure)) => failure
                .parts
                .iter()
                .map(|Part { span, message, .. }| match span {
                    Some(span) if names_line(message, &self.named, span.line) => message.clone(),
                    Some(span) => format!("in `{}` at line {}: {message}", self.named, span.line),
                    None => format!("in `{}`: {message}", self.named),
                })
                .collect::<Vec<_>>()
                .join("; "),
            _ => String::new(),
        }
    }
}

/// Whether `message` starts by naming the include `named` and its line `line` itself, so a prefix saying where would
/// repeat it.
fn names_line(message: &str, named: &str, line: usize) -> bool {
    message.starts_with(&format!("`{named}` line {line} "))
}

thread_local! {
    /// For each include this thread is rendering, innermost last, the failed includes its code has called so far.
    static FAILED_CALLS: std::cell::RefCell<Vec<Vec<Arc<Entry>>>> = const { std::cell::RefCell::new(Vec::new()) };
    /// The messages `include()` raised on this thread for failed includes, by identity, so an error carrying one is
    /// known to be the include's while a script that catches it still gets readable text.
    static RAISED: std::cell::RefCell<Vec<(rhai::ImmutableString, Arc<Entry>)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Forgets the messages raised for failed includes; called as each page or layout block starts.
pub(super) fn forget_raised() {
    RAISED.with(|r| r.borrow_mut().clear());
}

/// Whether `err` came from an include that failed during a page render. The page's block adds no error of its own:
/// the registry reports the include once, after rendering.
pub(super) fn is_include_failure(err: &EvalAltResult) -> bool {
    failed_include(err).is_some()
}

/// The failed include behind `err`, however deep in function calls it was raised.
fn failed_include(err: &EvalAltResult) -> Option<Arc<Entry>> {
    match err {
        EvalAltResult::ErrorRuntime(value, _) => {
            let text = value.read_lock::<rhai::ImmutableString>()?;
            RAISED.with(|r| {
                r.borrow()
                    .iter()
                    .find(|(raised, _)| raised.ptr_eq(&text))
                    .map(|(_, entry)| entry.clone())
            })
        }
        EvalAltResult::ErrorInFunctionCall(_, _, inner, _)
        | EvalAltResult::ErrorInModule(_, inner, _) => failed_include(inner),
        _ => None,
    }
}

/// Collects the failed includes called while it lives into the include render that made it.
struct CallCollector;

impl CallCollector {
    fn start() -> Self {
        FAILED_CALLS.with(|f| f.borrow_mut().push(Vec::new()));
        Self
    }

    fn finish(self) -> Vec<Arc<Entry>> {
        std::mem::forget(self);
        FAILED_CALLS
            .with(|f| f.borrow_mut().pop())
            .unwrap_or_default()
    }
}

impl Drop for CallCollector {
    /// Only reached when the render unwinds; `finish` forgets the collector.
    fn drop(&mut self) {
        FAILED_CALLS.with(|f| f.borrow_mut().pop());
    }
}

/// Notes `entry`, which reaches a failed include, in the include render this thread is running, if any.
fn note_failed_call(entry: &Arc<Entry>) {
    FAILED_CALLS.with(|f| {
        if let Some(calls) = f.borrow_mut().last_mut()
            && !calls.iter().any(|c| Arc::ptr_eq(c, entry))
        {
            calls.push(entry.clone());
        }
    });
}

#[cfg(test)]
type Hook = Box<dyn Fn(&Path, bool) + Send + Sync>;

/// Finds include files and renders them with the site's `site` and `data`.
pub(crate) struct IncludeRegistry {
    roots: Roots,
    /// The site's modules, for saying which one has a function an include called without importing it.
    modules: ModuleRegistry,
    /// Each root as given, with its canonical form, so a canonical include path can be named the way the site is.
    real_roots: Vec<(PathBuf, PathBuf)>,
    /// The site root as given, shared with every render's `include`.
    site_root: Arc<Path>,
    /// What a render outside a page uses; a page render's link context supplies its own.
    markdown: RwLock<MarkdownConfig>,
    /// `site` and `data`, which a render's scope takes a reference-count copy of.
    site: RwLock<Arc<SiteScope>>,
    files: Mutex<HashMap<PathBuf, FileCell>>,
    state: Mutex<State>,
    reads: AtomicUsize,
    parses: AtomicUsize,
    renders: AtomicUsize,
    /// Called by `get` between its bookkeeping and the render or wait, with whether this thread owns the render.
    #[cfg(test)]
    hook: OnceLock<Hook>,
}

struct SiteScope {
    site: PerThread<Map>,
    data: PerThread<Map>,
}

impl SiteScope {
    fn new(site: Map, data: Map) -> Arc<Self> {
        Arc::new(Self {
            site: PerThread::new(site),
            data: PerThread::new(data),
        })
    }
}

#[derive(Default)]
struct State {
    entries: HashMap<Key, Arc<Entry>>,
    /// The includes each thread is rendering, outermost first.
    stacks: HashMap<ThreadId, Vec<Key>>,
    /// The include each thread is waiting on another thread to render.
    waiting: HashMap<ThreadId, Key>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Undoes `get`'s bookkeeping however it returns.
/// If the owner unwinds before setting the entry, it fails the entry so waiting threads don't block forever.
struct Cleanup<'a> {
    registry: &'a IncludeRegistry,
    entry: &'a Entry,
    me: ThreadId,
    owner: bool,
}

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        if self.owner && self.entry.rendered.get().is_none() {
            let message = "rendering this include stopped unexpectedly".to_string();
            let _ = self.entry.rendered.set(Err(Failure::own((None, message))));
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

impl IncludeRegistry {
    pub(crate) fn new(roots: Roots, modules: ModuleRegistry) -> Self {
        let real_roots = roots.real_roots();
        Self {
            site_root: roots.site.as_path().into(),
            roots,
            modules,
            real_roots,
            markdown: RwLock::default(),
            site: RwLock::new(SiteScope::new(Map::new(), Map::new())),
            files: Mutex::default(),
            state: Mutex::default(),
            reads: AtomicUsize::new(0),
            parses: AtomicUsize::new(0),
            renders: AtomicUsize::new(0),
            #[cfg(test)]
            hook: OnceLock::new(),
        }
    }

    /// The `site` and `data` every include render sees.
    /// Renders made with the earlier ones are dropped, so none is reused with the wrong values.
    pub(crate) fn set_site_scope(&self, site: Map, data: Map) {
        *self.site.write().unwrap_or_else(|e| e.into_inner()) = SiteScope::new(site, data);
        self.lock().entries.clear();
    }

    /// Takes `from`'s `site` and `data`, for a registry that replaces it.
    pub(crate) fn copy_site_scope(&self, from: &Self) {
        let scope = from.site.read().unwrap_or_else(|e| e.into_inner()).clone();
        *self.site.write().unwrap_or_else(|e| e.into_inner()) = scope;
        self.lock().entries.clear();
    }

    pub(crate) fn set_markdown(&self, config: MarkdownConfig) {
        *self.markdown.write().unwrap_or_else(|e| e.into_inner()) = config;
    }

    pub(crate) fn markdown(&self) -> MarkdownConfig {
        self.markdown
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn stats(&self) -> IncludeStats {
        IncludeStats {
            reads: self.reads.load(Ordering::Relaxed),
            parses: self.parses.load(Ordering::Relaxed),
            renders: self.renders.load(Ordering::Relaxed),
        }
    }

    /// One error for each include render that failed since the last call, in path order, naming the first page
    /// that called it (the least by path) and how many did.
    /// A caller for which `ignored` is true isn't counted, and an include only such callers reached adds no error.
    /// The renders are dropped, so a later render of the site starts afresh.
    pub(crate) fn take_failures(&self, ignored: &dyn Fn(&Path) -> bool) -> Vec<Error> {
        let entries = std::mem::take(&mut self.lock().entries);
        let mut entries: Vec<(Key, Arc<Entry>)> = entries.into_iter().collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries
            .into_iter()
            .filter_map(|(_, entry)| self.failure_error(&entry, ignored))
            .collect()
    }

    /// The error for `entry`, if it failed for reasons of its own and a page called it.
    /// A failure no page reached was reported to its caller as that caller's own error.
    fn failure_error(&self, entry: &Entry, ignored: &dyn Fn(&Path) -> bool) -> Option<Error> {
        let Some(Err(failure)) = entry.rendered.get() else {
            return None;
        };
        if entry.on_failed_module.load(Ordering::Acquire) {
            return None;
        }
        let (first_part, rest) = failure.parts.split_first()?;
        let callers = lock(&entry.callers);
        let callers: Vec<&PathBuf> = callers.iter().filter(|c| !ignored(c)).collect();
        let first = self.site_relative(callers.first()?);
        let mut message = if rest.is_empty() {
            first_part.message.clone()
        } else {
            failure
                .parts
                .iter()
                .map(|Part { span, message, .. }| match span {
                    Some(span) if names_line(message, &entry.named, span.line) => message.clone(),
                    Some(span) => format!("line {}: {message}", span.line),
                    None => message.clone(),
                })
                .collect::<Vec<_>>()
                .join("; ")
        };
        let _ = match callers.len() {
            1 => write!(message, " (called from `{first}`)"),
            n => write!(
                message,
                " (called from {n} pages with these arguments, first `{first}`)"
            ),
        };
        // The error points at the first located part, so the module frames shown are that part's.
        let located = failure.parts.iter().find(|p| p.span.is_some());
        Some(Error::new(
            &entry.file,
            ErrorKind::Script(Box::new(ScriptError {
                message,
                location: located.and_then(|p| p.span),
                stack: located.map(|p| p.stack.clone()).unwrap_or_default(),
                pages: Vec::new(),
            })),
        ))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    #[cfg(test)]
    fn set_hook(&self, hook: Hook) {
        assert!(self.hook.set(hook).is_ok(), "hook already set");
    }

    /// `real`, a canonical path, under its root as the site gave it.
    fn shown(&self, real: &Path) -> PathBuf {
        self.real_roots
            .iter()
            .find_map(|(given, root)| Some(given.join(real.strip_prefix(root).ok()?)))
            .unwrap_or_else(|| real.to_path_buf())
    }

    /// `real` relative to the site or theme root, with `/` separators, for messages.
    fn named(&self, real: &Path) -> String {
        let content = self.roots.site.join("content");
        let rest = self.real_roots.iter().find_map(|(given, root)| {
            let rest = real.strip_prefix(root).ok()?;
            Some(if *given == content {
                Path::new("content").join(rest)
            } else {
                rest.to_path_buf()
            })
        });
        rest.map_or_else(|| real.display().to_string(), |rest| slashed(&rest))
    }

    /// `real` relative to the `includes/` folder that holds it, or else named as `named` does, for a loop's chain.
    fn short(&self, real: &Path) -> String {
        let content = self.roots.site.join("content");
        self.real_roots
            .iter()
            .filter(|(given, _)| *given != content)
            .find_map(|(_, root)| real.strip_prefix(root.join("includes")).ok())
            .map_or_else(|| self.named(real), slashed)
    }

    /// `path`, a page's source, relative to the site root as given.
    fn site_relative(&self, path: &Path) -> String {
        path.strip_prefix(&self.roots.site)
            .map_or_else(|_| path.display().to_string(), slashed)
    }

    /// The render of the include `name`, named in `from`, with `args` as its `include` map.
    /// An `Err` is a mistake in the call itself, which is the calling page's error.
    fn include(
        &self,
        engine: &Engine,
        name: &str,
        mut args: Map,
        from: Option<&Path>,
    ) -> Result<Arc<Entry>, String> {
        check_args(engine, name, &mut args)?;
        let real = lookup::find(&self.roots, Kind::Include, name, from).map_err(|e| e.0)?;
        record::note_file(&real);
        if !real
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("rhai"))
        {
            return Err(format!(
                "`{}` isn't an include: an include is a `.md` or `.rhai` file",
                self.named(&real)
            ));
        }
        let key = canonical_key(&args).map_err(|type_name| {
            format!("`include(\"{name}\")` can't pass a value of type {type_name}")
        })?;
        self.get(engine, (real, key), args)
    }

    /// The entry for `key`, rendering it on first use.
    /// The first thread to ask renders it; the others wait for that result.
    /// An include that would wait on itself, on this thread or through others, gets the loop's entry instead.
    fn get(&self, engine: &Engine, key: Key, args: Map) -> Result<Arc<Entry>, String> {
        let me = std::thread::current().id();
        let (entry, owner) = {
            let mut state = self.lock();
            if let Some(done) = state.entries.get(&key)
                && done.rendered.get().is_some()
            {
                return Ok(done.clone());
            }
            if let Some(chain) = cycle(&state.stacks, &state.waiting, me, &key) {
                return Ok(self.loop_entry(&mut state, &chain));
            }
            if state.stacks.get(&me).map_or(0, Vec::len) >= MAX_DEPTH {
                return Err(format!(
                    "includes nest more than {MAX_DEPTH} deep; an include that includes itself needs arguments that end the recursion"
                ));
            }
            let entry = state
                .entries
                .entry(key.clone())
                .or_insert_with(|| Arc::new(self.entry(&key.0)))
                .clone();
            let owned = state
                .stacks
                .iter()
                .any(|(t, s)| *t != me && s.contains(&key));
            if owned {
                state.waiting.insert(me, key.clone());
            } else {
                state.stacks.entry(me).or_default().push(key.clone());
            }
            (entry, !owned)
        };
        let _cleanup = Cleanup {
            registry: self,
            entry: &entry,
            me,
            owner,
        };
        #[cfg(test)]
        if let Some(hook) = self.hook.get() {
            hook(&key.0, owner);
        }
        // Only the thread whose stack holds `key` renders it, so the loop check above sees every render in progress.
        if owner {
            self.renders.fetch_add(1, Ordering::Relaxed);
            // Kept on the entry rather than this thread, so every use of it counts the same whichever page rendered it.
            // Captured whether or not this thread is recording: the entry is reused by every page of the build,
            // and the first to render it may be one that isn't, such as a data script's.
            let (((result, reached), deps), calls) = super::retry::on_race(
                || {
                    let collector = CallCollector::start();
                    let rendered = record::capture(|| {
                        super::modules::watch_failed_modules(|| {
                            self.render(engine, &key.0, args.clone(), &entry)
                        })
                    });
                    (rendered, collector.finish())
                },
                |(((result, _), _), _)| result.is_err(),
            );
            entry
                .on_failed_module
                .store(reached && result.is_err(), Ordering::Release);
            let _ = entry.deps.set(deps);
            let _ = entry.failed_calls.set(calls);
            let _ = entry.rendered.set(result);
        } else {
            entry.rendered.wait();
        }
        Ok(entry.clone())
    }

    fn entry(&self, real: &Path) -> Entry {
        Entry {
            file: self.shown(real),
            named: self.named(real),
            rendered: OnceLock::new(),
            failed_calls: OnceLock::new(),
            callers: Mutex::default(),
            on_failed_module: AtomicBool::new(false),
            deps: OnceLock::new(),
        }
    }

    /// The failed entry for the loop `chain`, which ends with the key it starts with.
    /// It's keyed by the loop, starting at its smallest key, so the loop is one error whichever include a page
    /// entered it by and whichever thread found it.
    fn loop_entry(&self, state: &mut State, chain: &[Key]) -> Arc<Entry> {
        let ring = from_smallest(chain);
        let text = ring
            .iter()
            .map(|(path, _)| self.short(path))
            .collect::<Vec<_>>()
            .join(" → ");
        let first = &ring[0].0;
        let message = if ring.len() == 2 {
            format!("`{}` includes itself: {text}", self.named(first))
        } else {
            format!("includes include each other in a loop: {text}")
        };
        let key = (first.clone(), format!("\0loop {text}"));
        state
            .entries
            .entry(key)
            .or_insert_with(|| {
                let entry = self.entry(first);
                let _ = entry.rendered.set(Err(Failure::own((None, message))));
                Arc::new(entry)
            })
            .clone()
    }

    /// Renders `real` with `args` in a fresh scope.
    fn render(
        &self,
        engine: &Engine,
        real: &Path,
        args: Map,
        entry: &Entry,
    ) -> Result<Html, Failure> {
        let file = entry.file.display().to_string();
        let config = fragment_config(&self.markdown());
        let parsed = self
            .parsed(engine, real, &entry.named, &file, config.math)
            .map_err(Failure::own)?;
        let _saved = SavedPosition::save();
        let _in_include = InInclude::enter();
        let mut scope = self.scope(IncludeArgs::new(args, &entry.named, self.site_root.clone()));
        let include = Include {
            engine,
            modules: &self.modules,
            named: &entry.named,
            file: &file,
        };
        let (Parsed::Markdown { can_race, .. } | Parsed::Script { can_race, .. }) = &*parsed;
        super::retry::guarded(*can_race, &mut scope, |scope| match &*parsed {
            Parsed::Markdown {
                extracted,
                doc,
                asts,
                ..
            } => include.markdown(extracted, doc, asts, scope, &config),
            Parsed::Script { ast, code, .. } => include.script(ast, code, scope, &config),
        })
    }

    /// `real` read and parsed, which happens once however many threads ask.
    fn parsed(
        &self,
        engine: &Engine,
        real: &Path,
        named: &str,
        file: &str,
        math: bool,
    ) -> Result<Arc<Parsed>, Part> {
        let cell = lock(&self.files)
            .entry(real.to_path_buf())
            .or_default()
            .clone();
        cell.get_or_init(|| self.parse(engine, real, named, file, math).map(Arc::new))
            .clone()
    }

    fn parse(
        &self,
        engine: &Engine,
        real: &Path,
        named: &str,
        file: &str,
        math: bool,
    ) -> Result<Parsed, Part> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        let source =
            std::fs::read_to_string(real).map_err(|e| (None, format!("can't be read: {e}")))?;
        self.parses.fetch_add(1, Ordering::Relaxed);
        let compile = |code: &str, at: &dyn Fn(Position) -> Option<Span>| {
            let mut ast = engine
                .compile(code)
                .map_err(|e| (at(e.position()), parse_message(&e)))?;
            ast.set_source(file);
            Ok(ast)
        };
        if real
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("rhai"))
        {
            let ast = compile(&source, &file_span)?;
            let can_race = super::retry::can_race(&source, &ast);
            return Ok(Parsed::Script {
                ast,
                code: source,
                can_race,
            });
        }
        if crate::frontmatter::has_front_matter(&source) {
            return Err((
                Some(Span { line: 1, column: 1 }),
                format!(
                    "`{named}` starts with front matter, which an include can't have; pass values in the `include()` map instead, or, if the first line is meant as a thematic break, write it as `***`"
                ),
            )
                .into());
        }
        let ranges = crate::page::code_ranges(&source, math);
        let extracted =
            blocks::extract(&source, 1, &ranges).map_err(|e| (Some(e.span), e.message))?;
        let doc = markdown::parse_extracted(&extracted, 1, math);
        // Each block runs with a fresh set of imports, so the imports earlier blocks made go before it, as a page's
        // bound modules go before its blocks.
        let mut carried = String::new();
        let mut asts = Vec::with_capacity(extracted.blocks.len());
        // A closure one block makes can be passed to a method another calls.
        let mut names = super::retry::RaceNames::default();
        for block in &extracted.blocks {
            let prefix = carried.chars().count();
            let code = format!("{carried}{}", block.source);
            let compiled = compile(&code, &|pos| in_file(block.span, prefix, pos)).map(|ast| {
                carried.push_str(&own_imports(&ast, prefix, &self.modules, Path::new(file)));
                names.extend(&super::retry::RaceNames::of(&block.source, &ast));
                BlockAst { ast, prefix, code }
            });
            asts.push(compiled);
        }
        Ok(Parsed::Markdown {
            extracted,
            doc,
            asts,
            can_race: names.can_race(),
        })
    }

    /// A fresh scope holding only `include`, `site` and `data`, read-only values shared per thread and include
    /// depth, since a block running a nested include holds its own locked, or copies, for a render again after a
    /// data race.
    fn scope(&self, args: IncludeArgs) -> Scope<'static> {
        let scopes = self.site.read().unwrap_or_else(|e| e.into_inner()).clone();
        let depth = super::INCLUDE_DEPTH.with(std::cell::Cell::get);
        let (site, data) = (scopes.site.for_render(depth), scopes.data.for_render(depth));
        let mut scope = Scope::with_capacity(3);
        scope.push_constant("include", super::retry::constant(Dynamic::from(args)));
        scope.push_constant("site", site);
        scope.push_constant("data", data);
        scope
    }
}

/// `path`'s components joined with `/`.
pub(super) fn slashed(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// A string that's the same for two argument maps exactly when they hold the same values: keys in sorted order,
/// every value tagged with its type (so `"1"` and `1` differ), strings and keys prefixed with their length, floats
/// by their bits.
/// The `Err` is the type name of a value an include can't take.
pub(crate) fn canonical_key(args: &Map) -> Result<String, String> {
    fn map(map: &Map, out: &mut String) -> Result<(), String> {
        let mut pairs: Vec<_> = map.iter().collect();
        pairs.sort_by(|a, b| a.0.cmp(b.0));
        out.push('{');
        for (i, (k, v)) in pairs.into_iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(out, "{}:{k}=", k.len());
            value(v, out)?;
        }
        out.push('}');
        Ok(())
    }
    fn value(v: &Dynamic, out: &mut String) -> Result<(), String> {
        if let Some(m) = v.read_lock::<Map>() {
            return map(&m, out);
        }
        if let Some(items) = v.read_lock::<rhai::Array>() {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                value(item, out)?;
            }
            out.push(']');
            return Ok(());
        }
        let _ = if v.is_unit() {
            write!(out, "u")
        } else if let Ok(b) = v.as_bool() {
            write!(out, "b{b}")
        } else if let Ok(n) = v.as_int() {
            write!(out, "i{n}")
        } else if let Ok(f) = v.as_float() {
            write!(out, "f{:x}", f.to_bits())
        } else if let Ok(c) = v.as_char() {
            write!(out, "c{}", u32::from(c))
        } else if let Some(s) = v.read_lock::<rhai::ImmutableString>() {
            write!(out, "s{}:{}", s.len(), s.as_str())
        } else {
            return Err(v.type_name().to_string());
        };
        Ok(())
    }
    let mut out = String::new();
    map(args, &mut out)?;
    Ok(out)
}

/// One include file being rendered.
struct Include<'a> {
    engine: &'a Engine,
    modules: &'a ModuleRegistry,
    /// The file relative to its root, for messages.
    named: &'a str,
    /// The file as the site names it, which is the source its code runs under.
    file: &'a str,
}

impl Include<'_> {
    fn markdown(
        &self,
        extracted: &Extracted,
        doc: &Document,
        asts: &[Result<BlockAst, Part>],
        scope: &mut Scope<'static>,
        config: &MarkdownConfig,
    ) -> Result<Html, Failure> {
        let mut outputs = Vec::with_capacity(extracted.blocks.len());
        let mut failure = Failure::default();
        for (block, ast) in extracted.blocks.iter().zip(asts) {
            match self.block(scope, block, ast) {
                Ok(out) => outputs.push(out),
                Err(f) => {
                    failure.absorb(f);
                    outputs.push(Output::Nothing);
                }
            }
        }
        // Block output is text or ready markup, never a Markdown link, so the unspliced tree has every link, and its
        // problems are reported with the blocks' own.
        failure.absorb(link_failure(doc, true));
        failure.into_result()?;
        let mut doc = doc.clone();
        splice::splice(&mut doc, &outputs, &extracted.map.lines());
        mark_lines(&mut doc);
        let html = render_with_headings(doc, &mut outputs, config)?;
        Ok(unmark_lines(html, self.file))
    }

    fn block(
        &self,
        scope: &mut Scope<'static>,
        block: &Block,
        compiled: &Result<BlockAst, Part>,
    ) -> Result<Output, Failure> {
        let BlockAst { ast, prefix, code } = compiled
            .as_ref()
            .map_err(|part| Failure::own(part.clone()))?;
        set_position(self.file, block.span, *prefix);
        let at = |pos: Position| in_file(block.span, *prefix, pos);
        let before = scope.len();
        let result = match block.kind {
            BlockKind::Setup => self.engine.run_ast_with_scope(scope, ast).map(|()| None),
            BlockKind::Output => self
                .engine
                .eval_ast_with_scope::<Dynamic>(scope, ast)
                .map(Some),
        };
        // An include that can race renders with copies from its first line, so what a block declares becomes a copy
        // too, which a later block's closure can read inside a method called on it.
        super::retry::copy_constants(scope, before);
        match result {
            Ok(None) => Ok(Output::Nothing),
            Ok(Some(value)) => {
                to_output(value, Escape::Html).map_err(|e| Failure::own((Some(block.span), e)))
            }
            Err(e) => Err(self.failure(*e, code, at)),
        }
    }

    /// `err`, raised by this include's `code`, as a failure, explaining a namespace the include never imported.
    fn failure(
        &self,
        err: EvalAltResult,
        code: &str,
        at: impl Fn(Position) -> Option<Span>,
    ) -> Failure {
        let hint = self.import_hint(&err, code);
        let mut failure = failure_of(err, code, at);
        if let (Some(hint), [part]) = (hint, failure.parts.as_mut_slice()) {
            part.message = hint;
        }
        failure
    }

    /// What to say instead of Rhai's "Module not found" when `code` calls a namespace it never imported.
    fn import_hint(&self, err: &EvalAltResult, code: &str) -> Option<String> {
        if !matches!(err, EvalAltResult::ErrorModuleNotFound(..)) {
            return None;
        }
        let missing::Call {
            namespace,
            function,
            arity,
        } = missing::call(err, code)?;
        let import = |name: &str| format!("`import {} as {namespace};`", string_literal(name));
        let providers = self.modules.providers(&function, arity);
        let imports = if providers.is_empty() {
            import(&namespace)
        } else {
            providers
                .iter()
                .map(|p| import(&p.name))
                .collect::<Vec<_>>()
                .join(" or ")
        };
        Some(format!(
            "`{namespace}::{function}` isn't available here: an include gets no modules from the page; add {imports} to `{}` before the call",
            self.named
        ))
    }

    /// A script include's last expression, as markup: `raw()` output as it is, anything else as Markdown.
    fn script(
        &self,
        ast: &AST,
        code: &str,
        scope: &mut Scope<'static>,
        config: &MarkdownConfig,
    ) -> Result<Html, Failure> {
        let start = Span { line: 1, column: 1 };
        set_position(self.file, start, 0);
        let value = self
            .engine
            .eval_ast_with_scope::<Dynamic>(scope, ast)
            .map_err(|e| self.failure(*e, code, |pos| in_file(start, 0, pos)))?;
        // All of the output comes from the last expression, so that's the line it's attributed to.
        let line = ast
            .statements()
            .last()
            .and_then(|stmt| stmt.position().line())
            .unwrap_or(1);
        let made = |html: Html| self.made_at(html, line);
        let text = if value.is::<Html>() {
            return Ok(made(value.cast::<Html>()));
        } else if value.is_string() {
            value.into_string().unwrap_or_default()
        } else {
            match to_output(value, Escape::Html).map_err(|e| Failure::own((None, e)))? {
                Output::Html(m) => {
                    return Ok(made(Html {
                        markup: m.html,
                        origins: Vec::new(),
                        headings: m.headings,
                    }));
                }
                Output::Text(text) => text,
                Output::Nothing => return Ok(Html::new(String::new())),
            }
        };
        let doc = markdown::parse_with(&text, 1, config.math);
        // Lines in the returned Markdown aren't lines of the file, so none are given.
        self.check_links(&doc, false)?;
        render_with_headings(doc, &mut [], config).map(made)
    }

    /// `html`, made whole by line `line` of this include.
    fn made_at(&self, html: Html, line: usize) -> Html {
        if html.markup.is_empty() {
            return html;
        }
        let origins = vec![(
            0..html.markup.len(),
            Origin {
                file: PathBuf::from(self.file),
                line,
            },
        )];
        Html { origins, ..html }
    }

    /// A problem for every relative link in `doc`: an include lands on many pages, so there's nothing to be relative
    /// to.
    fn check_links(&self, doc: &Document, lines: bool) -> Result<(), Failure> {
        link_failure(doc, lines).into_result()
    }
}

/// A problem for every relative link in `doc`, at its line when `lines` is set.
fn link_failure(doc: &Document, lines: bool) -> Failure {
    let parts = relative_links(doc)
        .into_iter()
        .map(|(span, url)| (lines.then_some(span), relative_link_message(&url)).into())
        .collect();
    Failure {
        parts,
        causes: Vec::new(),
    }
}

/// Why the relative link `url` can't be used in an include, and what to use instead.
pub(super) fn relative_link_message(url: &str) -> String {
    format!(
        "link `{url}` is relative, but an include has no page of its own for it to be relative to; use a source link (`@/guide/rules.md`), a root-relative URL (`/guide/rules/`), an external URL or a `#fragment`"
    )
}

/// An include's spliced tree rendered, with ids for its headings and those of the includes it holds, which the page
/// it lands on renames to keep them unique there.
fn render_with_headings(
    doc: Document,
    outputs: &mut [Output],
    config: &MarkdownConfig,
) -> Result<Html, Failure> {
    render_fragment_with_headings(doc, outputs, config).map_err(|e| Failure::own((None, e)))
}

const LINE_OPEN: char = '\u{E004}';
const LINE_CLOSE: char = '\u{E005}';

/// Puts a marker naming its first line before each top-level block of an include's `doc`, for [`unmark_lines`] to
/// find in the rendered markup.
fn mark_lines(doc: &mut Document) {
    let blocks = std::mem::take(&mut doc.children);
    doc.children = Vec::with_capacity(blocks.len() * 2);
    for block in blocks {
        doc.children.push(Node {
            kind: NodeKind::Raw(format!("{LINE_OPEN}{}{LINE_CLOSE}", block.span.line)),
            span: block.span,
            children: Vec::new(),
        });
        doc.children.push(block);
    }
}

/// `html`, rendered from a tree [`mark_lines`] marked, without the markers, and with each block's markup attributed
/// to its line of `file`. The renderer starts every block on a new line, so the line break it put after a marker is
/// dropped with the marker, leaving the markup exactly as an unmarked tree renders.
fn unmark_lines(html: Html, file: &str) -> Html {
    let Html {
        markup: marked,
        mut headings,
        ..
    } = html;
    let mut markup = String::with_capacity(marked.len());
    // Each block's line and where its markup starts; each removed marker's end in `marked`, with the bytes removed
    // up to it.
    let mut starts: Vec<(usize, usize)> = Vec::new();
    let mut removed: Vec<(usize, usize)> = Vec::new();
    let mut rest = marked.as_str();
    while let Some(start) = rest.find(LINE_OPEN) {
        markup.push_str(&rest[..start]);
        let after = &rest[start + LINE_OPEN.len_utf8()..];
        let found = after
            .split_once(LINE_CLOSE)
            .and_then(|(n, tail)| Some((n.parse::<usize>().ok()?, tail)));
        let Some((line, tail)) = found else {
            markup.push(LINE_OPEN);
            rest = after;
            continue;
        };
        let tail = tail.strip_prefix('\n').unwrap_or(tail);
        starts.push((line, markup.len()));
        let end = marked.len() - tail.len();
        removed.push((end, end - markup.len()));
        rest = tail;
    }
    markup.push_str(rest);
    let mut origins = Vec::with_capacity(starts.len());
    for (i, &(line, start)) in starts.iter().enumerate() {
        let end = starts.get(i + 1).map_or(markup.len(), |&(_, next)| next);
        if start < end {
            let origin = Origin {
                file: PathBuf::from(file),
                line,
            };
            origins.push((start..end, origin));
        }
    }
    // Headings never hold a marker, so each moves back by the bytes removed before it.
    for heading in &mut headings {
        let shift = removed
            .iter()
            .take_while(|(end, _)| *end <= heading.at.start)
            .last()
            .map_or(0, |&(_, bytes)| bytes);
        heading.at = heading.at.start - shift..heading.at.end - shift;
        heading.scope = 0..markup.len();
    }
    Html {
        markup,
        origins,
        headings,
    }
}

/// `err`, raised by an include's code, as a failure: an include it called that failed is a cause, not a problem of
/// its own.
fn failure_of(err: EvalAltResult, code: &str, at: impl Fn(Position) -> Option<Span>) -> Failure {
    if let Some(entry) = failed_include(&err) {
        return Failure {
            parts: Vec::new(),
            causes: vec![entry],
        };
    }
    let err = runtime_error(err, at, Some(code));
    Failure::own(Part {
        span: err.location,
        message: err.message,
        stack: err.stack,
    })
}

/// An error naming the first value in `args`, however deep, that an include can't take.
/// An include's own `include` nested in `args` becomes the map it holds, as it was before `include` had a type of
/// its own, and a collection, such as a term's `pages`, becomes its array of pages.
fn check_args(engine: &Engine, name: &str, args: &mut Map) -> Result<(), String> {
    /// `value` with every `include` in it made a map and every collection its pages, or `None` when it holds neither.
    /// Only what leads to one is copied, so a shared value such as `site` is never written to.
    fn plain(value: &Dynamic) -> Option<Dynamic> {
        if let Some(nested) = value.read_lock::<IncludeArgs>() {
            return Some(Dynamic::from_map(nested.map().clone()));
        }
        if let Some(collection) = value.read_lock::<Collection>() {
            let pages = Dynamic::from_array(collection.pages().clone());
            return Some(plain(&pages).unwrap_or(pages));
        }
        if let Some(map) = value.read_lock::<Map>() {
            let mut changed: Option<Map> = None;
            for (k, v) in map.iter() {
                if let Some(v) = plain(v) {
                    changed
                        .get_or_insert_with(|| map.clone())
                        .insert(k.clone(), v);
                }
            }
            return changed.map(Dynamic::from_map);
        }
        if let Some(items) = value.read_lock::<rhai::Array>() {
            let mut changed: Option<rhai::Array> = None;
            for (i, v) in items.iter().enumerate() {
                if let Some(v) = plain(v) {
                    changed.get_or_insert_with(|| items.clone())[i] = v;
                }
            }
            return changed.map(Dynamic::from_array);
        }
        None
    }
    /// The path of the first unsupported value in `value`, found depth first in key order.
    fn first_bad(value: &Dynamic, path: String) -> Option<(String, &'static str)> {
        if let Some(map) = value.read_lock::<Map>() {
            return map
                .iter()
                .find_map(|(k, v)| first_bad(v, format!("{path}.{k}")));
        }
        if let Some(items) = value.read_lock::<rhai::Array>() {
            return items
                .iter()
                .enumerate()
                .find_map(|(i, v)| first_bad(v, format!("{path}[{i}]")));
        }
        let plain = value.is_unit()
            || value.is_int()
            || value.is_float()
            || value.is_bool()
            || value.is_string()
            || value.is_char();
        (!plain).then(|| (path, value.type_name()))
    }
    for value in args.values_mut() {
        if let Some(plain) = plain(value) {
            *value = plain;
        }
    }
    match args.iter().find_map(|(k, v)| first_bad(v, k.to_string())) {
        None => Ok(()),
        Some((path, type_name)) => Err(format!(
            "`include(\"{name}\")` can't pass `{path}`: it holds a value of type {}, and an include takes only strings, numbers, booleans, characters, `()`, arrays and maps",
            engine.map_type_name(type_name)
        )),
    }
}

/// Adds `include(name)`, `include(name, map)` and `include(name, include)`, which render through `registry`.
pub(crate) fn register(engine: &mut Engine, registry: Arc<IncludeRegistry>) {
    let one = registry.clone();
    let two = registry.clone();
    engine
        .register_fn(
            "include",
            move |ctx: NativeCallContext, name: &str| -> Result<Html, Box<rhai::EvalAltResult>> {
                call(&one, &ctx, name, Map::new())
            },
        )
        .register_fn(
            "include",
            move |ctx: NativeCallContext,
                  name: &str,
                  args: Map|
                  -> Result<Html, Box<rhai::EvalAltResult>> {
                call(&two, &ctx, name, args)
            },
        )
        // An include passing its own parameters on.
        .register_fn(
            "include",
            move |ctx: NativeCallContext,
                  name: &str,
                  args: IncludeArgs|
                  -> Result<Html, Box<rhai::EvalAltResult>> {
                call(&registry, &ctx, name, args.map().clone())
            },
        );
}

fn call(
    registry: &IncludeRegistry,
    ctx: &NativeCallContext,
    name: &str,
    args: Map,
) -> Result<Html, Box<rhai::EvalAltResult>> {
    if let Some(module) = super::modules::loading() {
        let module = registry.site_relative(&module);
        return Err(format!(
            "`{module}` calls `include(\"{name}\")` while it loads; a module's top-level code can't call `include()`, though an include may import modules; move the call into a function in the module for a page or include to call"
        )
        .into());
    }
    let from = ctx
        .call_source()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(super::current_file);
    let entry = registry.include(ctx.engine(), name, args, from.as_deref())?;
    if let Some(deps) = entry.deps.get() {
        record::merge(deps);
    }
    let page = super::current_page();
    // Done on every use, cached or not and caught or not, so which pages reach a failure doesn't depend on which
    // page rendered an include first.
    if entry.reaches_failure() {
        record::note_failed();
        note_failed_call(&entry);
        if let Some(page) = &page {
            entry.record(page);
        }
    }
    if entry.on_failed_module.load(Ordering::Acquire) {
        super::modules::note_reached_failed();
    }
    match entry.rendered.get() {
        Some(Ok(html)) => Ok(html.clone()),
        Some(Err(_)) => {
            let text = rhai::ImmutableString::from(entry.describe());
            if page.is_some() {
                RAISED.with(|r| r.borrow_mut().push((text.clone(), entry.clone())));
            }
            Err(Box::new(EvalAltResult::ErrorRuntime(
                text.into(),
                ctx.call_position(),
            )))
        }
        None => Err(format!("`{}` didn't finish rendering", entry.named).into()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;

    use assert_fs::TempDir;
    use assert_fs::prelude::*;

    use super::*;
    use crate::script::ScriptEngine;

    fn map(src: &str) -> Map {
        Engine::new().eval::<Map>(src).unwrap()
    }

    /// An engine for a site holding `files`.
    fn engine_with(files: &[(&str, &str)]) -> (TempDir, ScriptEngine) {
        let dir = TempDir::new().unwrap();
        for (path, text) in files {
            dir.child(path).write_str(text).unwrap();
        }
        let roots = Roots {
            site: dir.path().to_path_buf(),
            theme: None,
            ignore: Default::default(),
        };
        let mut engine = ScriptEngine::new(dir.path());
        engine.load_modules(&roots).unwrap();
        (dir, engine)
    }

    fn output_block(source: &str) -> Block {
        Block {
            kind: BlockKind::Output,
            source: source.into(),
            span: Span::default(),
        }
    }

    #[test]
    fn a_caught_include_failure_is_readable_and_still_reported() {
        let (_dir, engine) = engine_with(&[("includes/bad.md", "{{ nope() }}\n")]);
        let block = output_block(
            "let r = \"\"; try { r = include(\"bad.md\").to_string() } catch (e) { r = `caught: ${e}` } r",
        );
        let page = PathBuf::from("p.md");
        let out = engine
            .eval_block(&mut Scope::new(), &block, &page, &page, Escape::Html)
            .unwrap();
        let Output::Text(text) = out else {
            panic!("{out:?}")
        };
        assert!(
            text.starts_with("caught: in `includes/bad.md` at line 1:") && text.contains("nope"),
            "{text}"
        );
        let failures = engine.take_include_failures(&|_| false);
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert!(failures[0].path.ends_with("includes/bad.md"));
    }

    #[test]
    fn threads_rendering_includes_that_include_each_other_report_one_loop() {
        let (_dir, engine) = engine_with(&[
            ("includes/a.md", "A {{ include(\"b.md\") }}\n"),
            ("includes/b.md", "B {{ include(\"a.md\") }}\n"),
        ]);
        // Each thread owns its include before either includes the other, so one waits on the other across threads.
        let barrier = Barrier::new(2);
        let owners = AtomicUsize::new(0);
        engine.includes.set_hook(Box::new(move |_, owner| {
            if owner && owners.fetch_add(1, Ordering::SeqCst) < 2 {
                barrier.wait();
            }
        }));
        std::thread::scope(|s| {
            for (i, name) in ["a.md", "b.md"].into_iter().enumerate() {
                let engine = &engine;
                s.spawn(move || {
                    let page = PathBuf::from(format!("p{i}.md"));
                    let block = output_block(&format!("include(\"{name}\")"));
                    let result =
                        engine.eval_block(&mut Scope::new(), &block, &page, &page, Escape::Html);
                    assert!(result.is_err() && crate::script::failed_on_include());
                });
            }
        });
        let failures = engine.take_include_failures(&|_| false);
        assert_eq!(failures.len(), 1, "{failures:?}");
        let text = failures[0].kind.to_string();
        assert!(text.contains("a.md → b.md → a.md"), "{text}");
        assert!(text.contains("2 pages"), "{text}");
    }

    #[test]
    fn module_calling_include_while_another_thread_renders_it_does_not_hang() {
        let (dir, mut engine) = engine_with(&[
            (
                "content/m.rhai",
                "both_started();\ninclude(\"j.md\");\nfn f() { 1 }\n",
            ),
            (
                "includes/j.md",
                "{{ both_started(); import \"../content/m\" as m; m::f() }}\n",
            ),
        ]);
        // One thread compiles `m` and the other renders `j.md` before either reaches for what the other holds.
        let barrier = Arc::new(Barrier::new(2));
        engine.engine.register_fn("both_started", move || {
            barrier.wait();
        });
        let engine = Arc::new(engine);
        let (tx, rx) = std::sync::mpsc::channel();
        for (i, source) in ["import \"./m\" as m; m::f()", "include(\"j.md\")"]
            .into_iter()
            .enumerate()
        {
            let (engine, tx) = (engine.clone(), tx.clone());
            let page = dir.path().join(format!("content/p{i}.md"));
            std::thread::spawn(move || {
                let block = output_block(source);
                let result =
                    engine.eval_block(&mut Scope::new(), &block, &page, &page, Escape::Html);
                let on_include = crate::script::failed_on_include();
                let _ = tx.send((i, result.map_err(|e| e.message), on_include));
            });
        }
        let mut results: Vec<_> = (0..2)
            .map(|_| {
                rx.recv_timeout(std::time::Duration::from_secs(10))
                    .expect("the build hung")
            })
            .collect();
        results.sort_by_key(|(i, ..)| *i);
        let refusal = "`content/m.rhai` calls `include(\"j.md\")` while it loads";
        // The block importing `m` fails with the refusal; the block calling `j.md` defers to the include's error.
        match &results[0] {
            (_, Err(message), false) => assert!(message.contains(refusal), "{message}"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(results[1], (_, Err(_), true)), "{:?}", results[1]);
        // `j.md` failed only on `m`, which failed to compile, so `m` is reported in its place.
        assert!(engine.take_include_failures(&|_| false).is_empty());
        let failures = engine.take_module_failures();
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert_eq!(failures[0].path, dir.path().join("content/m.rhai"));
        let text = failures[0].kind.to_string();
        assert!(text.contains(refusal), "{text}");
    }

    #[test]
    fn canonical_key_sorts_keys_and_types_values() {
        let key = |src: &str| canonical_key(&map(src)).unwrap();
        assert_eq!(key("#{ a: 1, b: 2 }"), key("#{ b: 2, a: 1 }"));
        assert_eq!(
            key("#{ n: #{ y: [1, 'c'], x: () } }"),
            key("#{ n: #{ x: (), y: [1, 'c'] } }")
        );
        assert_ne!(key("#{ a: 1 }"), key("#{ a: \"1\" }"));
        assert_ne!(key("#{ a: 1 }"), key("#{ a: 1.0 }"));
        assert_ne!(key("#{ a: true }"), key("#{ a: \"true\" }"));
        assert_ne!(key("#{ a: 0.0 }"), key("#{ a: -0.0 }"));
        assert_ne!(key("#{ a: [1, 2] }"), key("#{ a: [[1], 2] }"));
        // Lengths keep a string's content from passing for structure.
        assert_ne!(key("#{ a: \"x\", b: \"y\" }"), key("#{ a: \"x,1:b=sy\" }"));
        assert_eq!(key("#{}"), "{}");
    }

    #[test]
    fn canonical_key_refuses_other_types() {
        let mut args = Map::new();
        args.insert("f".into(), Dynamic::from(Html::new(String::new())));
        assert!(canonical_key(&args).is_err());
    }

    #[test]
    fn line_markers_leave_the_markup_as_it_was_and_attribute_each_block() {
        let text = "# Title\n\nIntro *text*.\n\n- a\n- b\n\n> quote\n\n```\ncode\n```\n\n<div>\nraw\n</div>\n\n| A |\n| - |\n| 1 |\n\n## Two\n\nA note.[^n]\n\n---\n\n[^n]: The note.\n";
        let config = MarkdownConfig::default();
        let render = |mark: bool| {
            let mut doc = markdown::parse_with(text, 1, false);
            if mark {
                mark_lines(&mut doc);
            }
            render_with_headings(doc, &mut [], &config).unwrap_or_else(|_| panic!("render"))
        };
        let plain = render(false);
        let marked = unmark_lines(render(true), "includes/x.md");
        assert_eq!(marked.markup, plain.markup);
        assert_eq!(marked.headings, plain.headings);
        assert!(!plain.headings.is_empty());
        let lines: Vec<usize> = marked.origins.iter().map(|(_, o)| o.line).collect();
        assert_eq!(lines, [1, 3, 5, 8, 10, 14, 18, 22, 24, 26, 28]);
        let block = |line: usize| {
            let (range, _) = marked.origins.iter().find(|(_, o)| o.line == line).unwrap();
            &marked.markup[range.clone()]
        };
        assert_eq!(block(3), "<p>Intro <em>text</em>.</p>\n");
        assert!(block(1).starts_with("<h1"), "{}", block(1));
        assert!(
            marked
                .origins
                .windows(2)
                .all(|w| w[0].0.end == w[1].0.start)
        );
        assert_eq!(marked.origins.last().unwrap().0.end, marked.markup.len());
    }

    #[test]
    fn two_threads_racing_on_one_include_compute_it_once() {
        let dir = TempDir::new().unwrap();
        dir.child("includes/card.md")
            .write_str("**{{ include.n }}**\n")
            .unwrap();
        let roots = Roots {
            site: dir.path().to_path_buf(),
            theme: None,
            ignore: Default::default(),
        };
        let mut engine = ScriptEngine::new(dir.path());
        engine.load_modules(&roots).unwrap();
        // The first two requests meet before either renders, so one owns the render and the other waits on it.
        let barrier = Barrier::new(2);
        let met = AtomicUsize::new(0);
        let owners = Arc::new(AtomicUsize::new(0));
        let counted = owners.clone();
        engine.includes.set_hook(Box::new(move |_, owner| {
            if met.fetch_add(1, Ordering::SeqCst) < 2 {
                barrier.wait();
                if owner {
                    counted.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
        }));
        let block = Block {
            kind: BlockKind::Output,
            source: "include(\"card.md\", #{ n: 1 })".into(),
            span: Span::default(),
        };
        let outputs: Vec<Output> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..2)
                .map(|i| {
                    let (engine, block) = (&engine, &block);
                    s.spawn(move || {
                        let page = PathBuf::from(format!("p{i}.md"));
                        let mut scope = Scope::new();
                        engine
                            .eval_block(&mut scope, block, &page, &page, Escape::Html)
                            .unwrap()
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert_eq!(outputs[0], outputs[1]);
        assert!(
            matches!(&outputs[0], Output::Html(m) if m.html.contains("<strong>1</strong>")),
            "{outputs:?}"
        );
        assert_eq!(owners.load(Ordering::SeqCst), 1);
        let stats = engine.include_stats();
        assert_eq!((stats.reads, stats.parses, stats.renders), (1, 1, 1));
    }
}
