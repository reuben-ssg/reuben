//! The sandboxed Rhai engine that evaluates template blocks and sidecar scripts.

pub(crate) mod bindings;
pub mod collection;
pub(crate) mod helpers;
pub(crate) mod include;
pub(crate) mod lookup;
mod missing;
pub(crate) mod modules;

pub(crate) use lookup::{Roots, list_rhai, list_rhai_tree};

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::error::{Error, ErrorKind};

use crate::assets::{AssetMap, AssetMiss};
use crate::blocks::{Block, BlockKind};
use crate::config::MarkdownConfig;
use crate::doc::{Origin, Span};
use crate::html::escape_output;
use crate::links::PageIndex;
use crate::splice::{Markup, Output};
use crate::template::Escape;

/// What `data` holds under the key of a data script that failed after importing a module that failed at load.
/// Reading into it, iterating it or outputting it fails without an error of the page's own, since the module's error
/// and the data script's explain it.
#[derive(Clone, Copy)]
pub(crate) struct FailedData;

impl FailedData {
    const MESSAGE: &str = "this data comes from a data script that failed";

    fn fail<T>() -> Result<T, Box<rhai::EvalAltResult>> {
        modules::note_reached_failed();
        Err(Self::MESSAGE.into())
    }

    fn register(engine: &mut rhai::Engine) {
        engine
            .register_type_with_name::<FailedData>("FailedData")
            .register_indexer_get(|_: &mut FailedData, _: &str| Self::fail::<rhai::Dynamic>())
            .register_indexer_get(|_: &mut FailedData, _: i64| Self::fail::<rhai::Dynamic>())
            .register_fn("len", |_: &mut FailedData| Self::fail::<i64>())
            .register_fn("to_string", |_: &mut FailedData| Self::fail::<String>())
            .register_iterator::<FailedData>();
    }
}

impl IntoIterator for FailedData {
    type Item = rhai::Dynamic;
    type IntoIter = std::iter::Empty<rhai::Dynamic>;

    /// Iterating reaches the failed module too, but can't fail, so the loop just runs no times.
    fn into_iter(self) -> Self::IntoIter {
        modules::note_reached_failed();
        std::iter::empty()
    }
}

/// Raw markup from `raw`, `markdown` or `include`. `origins` are the byte ranges of `markup` a module or include
/// line made, with that line; markup a page, layout or sidecar made has none. `headings` are the headings an include
/// rendered into `markup`, in order.
#[derive(Clone)]
pub struct Html {
    pub markup: String,
    pub origins: Vec<(std::ops::Range<usize>, Origin)>,
    pub headings: Vec<IncludedHeading>,
}

impl Html {
    pub fn new(markup: String) -> Self {
        Self {
            markup,
            origins: Vec::new(),
            headings: Vec::new(),
        }
    }

    /// `markup`, made whole by the line `origin` names, if any.
    pub(crate) fn made_by(markup: String, origin: Option<Origin>) -> Self {
        let origins = origin.map(|o| (0..markup.len(), o)).into_iter().collect();
        Self {
            markup,
            origins,
            headings: Vec::new(),
        }
    }
}

/// A heading an include rendered. `id` is the id it has in the include's markup, at byte range `at` of that markup;
/// the page it lands on renames it to an id unique on the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncludedHeading {
    pub level: u8,
    pub text: String,
    pub id: String,
    pub at: std::ops::Range<usize>,
}

/// The paths of the module files compiled so far, as the strings Rhai holds as their sources.
pub(crate) type IncludeFiles = std::sync::Arc<std::sync::RwLock<std::collections::HashSet<String>>>;

#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub function: String,
    pub file: PathBuf,
    pub line: usize,
    pub column: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScriptError {
    pub message: String,
    pub location: Option<Span>,
    pub stack: Vec<Frame>,
}

impl std::fmt::Display for ScriptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

pub struct ScriptEngine {
    engine: rhai::Engine,
    include_files: IncludeFiles,
    modules: modules::ModuleRegistry,
    includes: Arc<include::IncludeRegistry>,
}

impl std::fmt::Debug for ScriptEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ScriptEngine")
    }
}

thread_local! {
    static CURRENT_FILE: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    /// Where the code being evaluated starts in `CURRENT_FILE`, so a position within it maps to a file position.
    static CURRENT_START: std::cell::Cell<Span> = const { std::cell::Cell::new(Span { line: 1, column: 1 }) };
    /// How many characters of imports `eval_block` put before the block's first line.
    static CURRENT_PREFIX: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static LINK_CONTEXT: std::cell::RefCell<Option<LinkContext>> = const { std::cell::RefCell::new(None) };
    static ASSET_MISSES: std::cell::RefCell<Vec<RecordedMiss>> = const { std::cell::RefCell::new(Vec::new()) };
    /// The page whose block `eval_block` is running, which an include that fails records as a caller.
    static CURRENT_PAGE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    /// Whether the last block `eval_block` ran failed only because an include it called failed.
    static FAILED_ON_INCLUDE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// How many include renders this thread is inside. While it's above zero, `url_for` and `markdown()` refuse
    /// relative links: the include's output is shared by every page that uses it.
    static INCLUDE_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Whether an include is rendering on this thread.
fn in_include() -> bool {
    INCLUDE_DEPTH.with(|d| d.get() > 0)
}

/// Marks this thread as rendering an include until dropped.
struct InInclude;

impl InInclude {
    fn enter() -> Self {
        INCLUDE_DEPTH.with(|d| d.set(d.get() + 1));
        Self
    }
}

impl Drop for InInclude {
    fn drop(&mut self) {
        INCLUDE_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

/// The page being rendered on this thread, if a block of it is running.
fn current_page() -> Option<PathBuf> {
    CURRENT_PAGE.with(|p| p.borrow().clone())
}

/// Whether the error the last `eval_block` on this thread returned came from an include that failed.
/// The registry reports that include once for the build, so the block adds no error of its own.
pub(crate) fn failed_on_include() -> bool {
    FAILED_ON_INCLUDE.with(std::cell::Cell::get)
}

pub use include::IncludeStats;

/// Makes `file`, with its code starting at `start` after `prefix` characters of imports, what positions in errors,
/// `print` and `asset()` misses are reported against.
fn set_position(file: &str, start: Span, prefix: usize) {
    CURRENT_FILE.with(|f| f.borrow_mut().replace_range(.., file));
    CURRENT_START.with(|s| s.set(start));
    CURRENT_PREFIX.with(|p| p.set(prefix));
}

/// The file being evaluated on this thread, if any.
fn current_file() -> Option<PathBuf> {
    CURRENT_FILE.with(|f| {
        let f = f.borrow();
        (!f.is_empty()).then(|| PathBuf::from(&*f))
    })
}

/// This thread's evaluation position, put back when dropped, so an include rendered in the middle of a block leaves
/// the caller's errors pointing into the caller.
struct SavedPosition {
    file: String,
    start: Span,
    prefix: usize,
}

impl SavedPosition {
    fn save() -> Self {
        Self {
            file: CURRENT_FILE.with(|f| f.borrow().clone()),
            start: CURRENT_START.with(std::cell::Cell::get),
            prefix: CURRENT_PREFIX.with(std::cell::Cell::get),
        }
    }
}

impl Drop for SavedPosition {
    fn drop(&mut self) {
        set_position(&self.file, self.start, self.prefix);
    }
}

/// An `asset()` call that named no file, with the file and position of the call.
#[derive(Debug, PartialEq, Eq)]
pub struct RecordedMiss {
    pub miss: AssetMiss,
    /// Empty when the call site isn't known.
    pub file: PathBuf,
    pub location: Option<Span>,
}

/// The page being rendered, which `url_for` and `markdown()` resolve source links against.
#[derive(Clone)]
pub struct LinkContext {
    pub index: Arc<PageIndex>,
    /// The page's path relative to `content/`.
    pub page_rel: PathBuf,
    pub base_path: String,
    /// What `markdown()` reads and writes: math, code highlighting, footnote back-links.
    pub markdown: MarkdownConfig,
    /// What `asset()` resolves static file paths against.
    pub assets: Arc<AssetMap>,
}

/// Records `miss` against the call site: the module file and line when `ctx` is in a module, otherwise the file
/// being evaluated, with the call's position mapped into it.
fn record_asset_miss(ctx: &rhai::NativeCallContext, includes: &IncludeFiles, miss: AssetMiss) {
    let pos = ctx.call_position();
    let in_include = ctx
        .call_source()
        .filter(|source| includes.read().is_ok_and(|f| f.contains(*source)));
    let (file, location) = match in_include {
        Some(source) => (PathBuf::from(source), file_span(pos)),
        None => {
            let start = CURRENT_START.with(std::cell::Cell::get);
            let prefix = CURRENT_PREFIX.with(std::cell::Cell::get);
            let location = in_file(start, prefix, pos);
            (CURRENT_FILE.with(|f| PathBuf::from(&*f.borrow())), location)
        }
    };
    ASSET_MISSES.with(|m| {
        m.borrow_mut().push(RecordedMiss {
            miss,
            file,
            location,
        });
    });
}

/// Where `pos`, in code that starts at `start` in its file, is in the file. `prefix` characters were put before the
/// code's first line, so a position there is counted from after them.
fn in_file(start: Span, prefix: usize, pos: rhai::Position) -> Option<Span> {
    let (line, col) = (pos.line()?, pos.position().unwrap_or(1));
    Some(Span {
        line: start.line + line - 1,
        column: if line == 1 {
            // A position inside the prefix (a failing import) is reported at the block's start.
            start.column + col.saturating_sub(prefix).max(1) - 1
        } else {
            col
        },
    })
}

/// The name the page's [`bindings::ModuleSet`] has in its scope. It isn't a Rhai name, so no script can read or
/// shadow it.
pub(crate) const MODULES_VAR: &str = "<modules>";

/// Puts `set` in `scope`, so blocks evaluated in it can call the bound modules by namespace.
/// An empty set adds nothing, so a page without bindings pays nothing.
pub(crate) fn push_modules(scope: &mut rhai::Scope<'static>, set: &bindings::ModuleSet) {
    if !set.is_empty() {
        scope.push_constant(MODULES_VAR, set.clone());
    }
}

/// Calls `f` with the module set `push_modules` put in `scope`, or `None` when it put none.
fn with_modules<R>(
    scope: &rhai::Scope<'static>,
    f: impl FnOnce(Option<&bindings::ModuleSet>) -> R,
) -> R {
    let set = scope
        .get(MODULES_VAR)
        .and_then(rhai::Dynamic::read_lock::<bindings::ModuleSet>);
    f(set.as_deref())
}

/// The name the [`CarriedImports`] of the file being evaluated have in its scope. Like [`MODULES_VAR`], no script can
/// read or shadow it.
pub(crate) const IMPORTS_VAR: &str = "<imports>";

/// The imports the blocks of `file` run so far made at their top level, as `import` statements, which go before each
/// later block of `file`. A sidecar's imports are its page's. A layout shares its page's scope but is another `file`,
/// so it gets only the sidecar's imports, through [`SidecarFns`], never the imports of the page's blocks.
#[derive(Clone)]
pub(crate) struct CarriedImports {
    pub(crate) file: PathBuf,
    pub(crate) text: String,
}

/// The name the [`SidecarFns`] of the page being evaluated have in its scope. Like [`MODULES_VAR`], no script can read
/// or shadow it.
pub(crate) const SIDECAR_FNS_VAR: &str = "<sidecar fns>";

/// The functions and imports of a page's sidecar, which its blocks and its layout's blocks can use. A function sees
/// the imports made at the top level of the script it is compiled with, so `imports` goes with them, and a layout gets
/// them even when the sidecar has no functions. A layout never gets the imports of the page's blocks.
#[derive(Clone)]
pub(crate) struct SidecarFns {
    /// `None` when the sidecar defines no function a block can call.
    ast: Option<std::sync::Arc<rhai::AST>>,
    imports: std::sync::Arc<str>,
    /// The sidecar, which Rhai can't tell a call frame's file is: it names the file of the merged AST.
    file: PathBuf,
}

/// The imports carried in `scope` for `file`'s blocks.
fn carried_imports(scope: &rhai::Scope<'static>, file: &Path) -> String {
    scope
        .get(IMPORTS_VAR)
        .and_then(rhai::Dynamic::read_lock::<CarriedImports>)
        .filter(|carried| carried.file == file)
        .map(|carried| carried.text.clone())
        .unwrap_or_default()
}

/// Makes `text` the imports carried in `scope` for `file`'s blocks.
fn carry_imports(scope: &mut rhai::Scope<'static>, file: &Path, text: String) {
    let carried = CarriedImports {
        file: file.to_path_buf(),
        text,
    };
    scope.set_or_push(IMPORTS_VAR, carried);
}

/// An `import` statement for each top-level `import "path" as alias;` in `ast` after its first `prefix` characters,
/// for the blocks after it. Each names the module's key, as a bound import does, so it finds the same module from a
/// layout as from `from`. An import whose path names no module from `from` is left out, so its error is reported
/// once, where it's written.
pub(crate) fn own_imports(
    ast: &rhai::AST,
    prefix: usize,
    registry: &modules::ModuleRegistry,
    from: &Path,
) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for stmt in ast.statements() {
        let rhai::Stmt::Import(import, pos) = stmt else {
            continue;
        };
        if pos.line() == Some(1) && pos.position().is_some_and(|column| column <= prefix) {
            continue;
        }
        let (rhai::Expr::StringConstant(path, _), alias) = (&import.0, &import.1) else {
            continue;
        };
        if alias.name.is_empty() {
            continue;
        }
        if let Ok(key) = registry.key_for(path, Some(from)) {
            let key = modules::string_literal(&key.to_string_lossy());
            let _ = write!(out, "import {key} as {}; ", alias.name);
        }
    }
    out
}

/// The imports to put before `source`: one for each binding in `scope` whose `alias::` appears in it.
fn imports_for(scope: &rhai::Scope<'static>, source: &str) -> String {
    with_modules(scope, |set| {
        set.map(|set| imports(set, source)).unwrap_or_default()
    })
}

fn imports(set: &bindings::ModuleSet, source: &str) -> String {
    let mut out = String::new();
    for binding in set.iter() {
        let alias = binding.alias.as_str();
        let named = source
            .match_indices(alias)
            .any(|(i, _)| source[i + alias.len()..].starts_with("::"));
        if named {
            let key = modules::string_literal(&binding.key.to_string_lossy());
            out.push_str(&format!("import {key} as {alias}; "));
        }
    }
    out
}

/// The `asset()` misses since the last call, in call order. Drains this thread's list.
pub fn take_asset_misses() -> Vec<RecordedMiss> {
    ASSET_MISSES.with(|m| std::mem::take(&mut *m.borrow_mut()))
}

/// Runs `f` with `ctx` as this thread's link context, then restores the previous one.
pub fn with_link_context<R>(ctx: LinkContext, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<LinkContext>);
    impl Drop for Restore {
        fn drop(&mut self) {
            LINK_CONTEXT.with(|c| *c.borrow_mut() = self.0.take());
        }
    }
    let _restore = Restore(LINK_CONTEXT.with(|c| c.borrow_mut().replace(ctx)));
    f()
}

/// Calls `f` with this thread's link context, or `None` outside a page render.
fn with_current_link<R>(f: impl FnOnce(Option<&LinkContext>) -> R) -> R {
    LINK_CONTEXT.with(|c| f(c.borrow().as_ref()))
}

impl ScriptEngine {
    /// Makes `url_for` use the site's `base_url`. Call before loading modules or data.
    pub fn set_base_url(&mut self, base_url: &str) {
        helpers::register_url_for(&mut self.engine, base_url);
    }

    /// Makes `markdown()` follow the site's `[markdown]` wherever it runs, data scripts included.
    /// A page render's `LinkContext` still supplies its own settings. Call before loading modules or data.
    pub fn set_markdown(&mut self, config: &MarkdownConfig) {
        helpers::register_markdown(&mut self.engine, &self.include_files, config.clone());
        self.includes.set_markdown(config.clone());
    }

    /// The `site` and `data` that includes see. Until it's called, both are empty.
    pub fn set_site_scope(&self, site: rhai::Map, data: rhai::Map) {
        self.includes.set_site_scope(site, data);
    }

    pub fn new(site_root: &Path) -> Self {
        let mut engine = rhai::Engine::new();
        engine.set_max_call_levels(32);
        engine.set_max_operations(1_000_000);
        engine.set_max_expr_depths(64, 32);
        engine.set_max_string_size(10_000_000);
        // Rhai's `sync` string interner sleeps 10 ms whenever two threads contend for it.
        engine.set_max_strings_interned(0);
        engine.set_max_array_size(100_000);
        engine.set_max_map_size(100_000);
        engine.disable_symbol("eval");
        let include_files = IncludeFiles::default();
        let roots = Roots {
            site: site_root.to_path_buf(),
            theme: None,
        };
        let modules = modules::ModuleRegistry::new(roots.clone(), include_files.clone());
        engine.set_module_resolver(modules.clone());
        let includes = Arc::new(include::IncludeRegistry::new(roots, modules.clone()));
        include::register(&mut engine, includes.clone());
        engine.on_print(|text| {
            CURRENT_FILE.with(|f| eprintln!("{}: {text}", f.borrow()));
        });
        engine.on_debug(|text, source, _| {
            let prefix = source.map(str::to_owned);
            CURRENT_FILE.with(|f| {
                let file = f.borrow();
                eprintln!("{}: {text}", prefix.as_deref().unwrap_or(&file));
            });
        });
        engine
            .register_type_with_name::<Html>("Html")
            .register_fn("to_string", |h: &mut Html| h.markup.clone());
        collection::register(&mut engine);
        FailedData::register(&mut engine);
        helpers::register(&mut engine, site_root, &include_files);
        Self {
            engine,
            include_files,
            modules,
            includes,
        }
    }

    /// Looks modules and includes up in `roots` from now on, and compiles every `*.rhai` file under the site's and the theme's
    /// `modules/` so a broken one is reported at load, before any page runs.
    /// A `.rhai` file left in `includes/` is an error too.
    pub(crate) fn load_modules(&mut self, roots: &Roots) -> Result<(), Vec<Error>> {
        self.modules = modules::ModuleRegistry::new(roots.clone(), self.include_files.clone());
        self.engine.set_module_resolver(self.modules.clone());
        let includes = include::IncludeRegistry::new(roots.clone(), self.modules.clone());
        includes.set_markdown(self.includes.markdown());
        self.includes = Arc::new(includes);
        include::register(&mut self.engine, self.includes.clone());
        let mut errors = leftover_includes(roots);
        let dirs: Vec<PathBuf> = std::iter::once(&roots.site)
            .chain(roots.theme.as_ref())
            .map(|root| root.join("modules"))
            .collect();
        let mut names = std::collections::BTreeSet::new();
        for dir in &dirs {
            match list_rhai_tree(dir) {
                Ok(files) => names.extend(files),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => errors.push(Error::new(dir, e)),
            }
        }
        for rel in names {
            let name = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            let compiled = self
                .modules
                .key_for(&name, None)
                .map_err(|e| {
                    let file = dirs.iter().map(|d| d.join(&rel)).find(|f| f.exists());
                    Error::new(file.unwrap_or_else(|| rel.clone()), script_message(e.0))
                })
                .and_then(|key| self.modules.get(&self.engine, &key));
            if let Err(e) = compiled {
                errors.push(e);
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    /// One error for each include that failed in the renders since the last call, naming the pages that called it.
    /// Includes render afresh after this.
    pub(crate) fn take_include_failures(&self) -> Vec<Error> {
        self.includes.take_failures()
    }

    /// One error for each `./` module that failed to compile in the renders since the last call, in path order.
    pub(crate) fn take_module_failures(&self) -> Vec<Error> {
        self.modules.take_render_failures()
    }

    #[doc(hidden)]
    pub fn include_stats(&self) -> IncludeStats {
        self.includes.stats()
    }

    pub(crate) fn module_registry(&self) -> &modules::ModuleRegistry {
        &self.modules
    }

    /// Compiles the module at `key`, a path the registry gave, unless it already was.
    pub(crate) fn compile_module(&self, key: &Path) -> Result<(), Error> {
        self.modules.get(&self.engine, key).map(drop)
    }

    /// Whether the source of any module this engine compiled contains `word`.
    pub(crate) fn modules_mention(&self, word: &str) -> bool {
        self.modules.mention(word)
    }

    /// Evaluates `block` from `file`, which is `page` or the layout rendering it. A call to a module the page doesn't
    /// bind is explained in terms of `page`.
    pub fn eval_block(
        &self,
        scope: &mut rhai::Scope<'static>,
        block: &Block,
        file: &Path,
        page: &Path,
        escape: Escape,
    ) -> Result<Output, ScriptError> {
        struct Restore(Option<PathBuf>);
        impl Drop for Restore {
            fn drop(&mut self) {
                CURRENT_PAGE.with(|p| *p.borrow_mut() = self.0.take());
            }
        }
        let _page = Restore(CURRENT_PAGE.with(|p| p.borrow_mut().replace(page.to_path_buf())));
        FAILED_ON_INCLUDE.with(|f| f.set(false));
        include::forget_raised();
        let file_str = file.display().to_string();
        let carried = carried_imports(scope, file);
        // The carried imports go after the bound ones, so an explicit import wins, as it does within a block.
        let mut imports = imports_for(scope, &block.source) + carried.as_str();
        let sidecar_fns = scope
            .get(SIDECAR_FNS_VAR)
            .and_then(rhai::Dynamic::read_lock::<SidecarFns>)
            .map(|fns| fns.clone());
        if let Some(fns) = &sidecar_fns
            && file != page
        {
            // The page's blocks carry the sidecar's imports already; a layout doesn't.
            imports.insert_str(0, &fns.imports);
        }
        let prefix = imports.chars().count();
        let source = if imports.is_empty() {
            std::borrow::Cow::Borrowed(block.source.as_str())
        } else {
            std::borrow::Cow::Owned(imports + block.source.as_str())
        };
        set_position(&file_str, block.span, prefix);
        let map_pos = |pos: rhai::Position| in_file(block.span, prefix, pos);
        let mut ast = self.engine.compile(&*source).map_err(|e| ScriptError {
            message: parse_message(&e),
            location: map_pos(e.position()),
            stack: Vec::new(),
        })?;
        ast.set_source(file_str);
        let mut shadowing: Vec<String> = Vec::new();
        let merged = sidecar_fns.as_ref().and_then(|fns| fns.ast.as_ref());
        if let Some(fns_ast) = merged {
            shadowing = ast.iter_functions().map(|f| f.name.to_string()).collect();
            // The block's own functions win over the sidecar's of the same name and arity.
            ast = fns_ast.merge(&ast);
        }
        let output = modules::failing_on_failed_modules(|| {
            let result = match block.kind {
                BlockKind::Setup => self.engine.run_ast_with_scope(scope, &ast).map(|()| None),
                BlockKind::Output => self
                    .engine
                    .eval_ast_with_scope::<rhai::Dynamic>(scope, &ast)
                    .map(Some),
            };
            match result {
                Ok(None) => Ok(Output::Nothing),
                Ok(Some(value)) => to_output(value, escape).map_err(|message| ScriptError {
                    message,
                    location: Some(block.span),
                    stack: Vec::new(),
                }),
                Err(e) => {
                    FAILED_ON_INCLUDE.with(|f| f.set(include::is_include_failure(&e)));
                    let hint = self.missing_hint(&e, &source, scope, page);
                    let mut err = runtime_error(*e, map_pos);
                    if let Some(hint) = hint {
                        err.message = hint;
                    }
                    self.add_global_hint(&mut err);
                    if let Some(fns) = sidecar_fns.as_ref().filter(|fns| fns.ast.is_some()) {
                        for frame in &mut err.stack {
                            if frame.file == file && !shadowing.contains(&frame.function) {
                                frame.file.clone_from(&fns.file);
                            }
                        }
                    }
                    Err(err)
                }
            }
        })?;
        let own = own_imports(&ast, prefix, &self.modules, file);
        if !own.is_empty() {
            carry_imports(scope, file, carried + own.as_str());
        }
        Ok(output)
    }

    /// What to say instead of Rhai's message when `err` is a call, made in `source`, to a namespace the page's scope
    /// doesn't bind and a shared module has the function.
    fn missing_hint(
        &self,
        err: &rhai::EvalAltResult,
        source: &str,
        scope: &rhai::Scope<'static>,
        page: &Path,
    ) -> Option<String> {
        let call = missing::call(err, source)?;
        let bound = with_modules(scope, |set| {
            set.is_some_and(|set| set.iter().any(|b| b.alias == call.namespace))
        });
        // An alias the block imported itself, or carries from an earlier block, is bound, and the function just
        // isn't in it, which Rhai's own message says.
        if bound || self.imports_alias(source, &call.namespace) {
            return None;
        }
        missing::hint(&call, &self.modules, page)
    }

    /// Adds to `err`'s message, when a module function failed to find a variable its module declares as a top-level
    /// `const`, that the function has to read it as `global::NAME`.
    fn add_global_hint(&self, err: &mut ScriptError) {
        let Some(frame) = err.stack.last() else {
            return;
        };
        let Some(name) = err
            .message
            .strip_prefix("Variable not found: ")
            .and_then(|rest| rest.split_whitespace().next())
        else {
            return;
        };
        let Some(source) = self.modules.source_of(&frame.file) else {
            return;
        };
        let declared = self.engine.compile(&source).is_ok_and(|ast| {
            ast.statements().iter().any(|stmt| {
                matches!(stmt, rhai::Stmt::Var(var, flags, _)
                    if flags.intersects(rhai::ASTFlags::CONSTANT) && var.0.name == name)
            })
        });
        if declared {
            err.message = format!(
                "{}; a module function can't see the module's top-level variables, so read the constant as `global::{name}`",
                err.message
            );
        }
    }

    /// Whether `source` imports a module as `alias` at its top level.
    fn imports_alias(&self, source: &str, alias: &str) -> bool {
        self.engine.compile(source).is_ok_and(|ast| {
            ast.statements()
                .iter()
                .any(|stmt| matches!(stmt, rhai::Stmt::Import(import, _) if import.1.name == alias))
        })
    }

    /// Runs `path`, the sidecar of `page`, in `scope`. Its code can call the modules bound in `scope`, as the page's
    /// blocks can.
    pub fn run_file(
        &self,
        scope: &mut rhai::Scope<'static>,
        path: &Path,
        page: &Path,
    ) -> Result<(), ScriptError> {
        let path_str = path.display().to_string();
        let start = Span { line: 1, column: 1 };
        set_position(&path_str, start, 0);
        let src = std::fs::read_to_string(path).map_err(|e| ScriptError {
            message: e.to_string(),
            location: None,
            stack: Vec::new(),
        })?;
        let imports = imports_for(scope, &src);
        let prefix = imports.chars().count();
        let source = imports.clone() + src.as_str();
        set_position(&path_str, start, prefix);
        let map_pos = |pos: rhai::Position| in_file(start, prefix, pos);
        let mut ast = self.engine.compile(&source).map_err(|e| ScriptError {
            message: parse_message(&e),
            location: map_pos(e.position()),
            stack: Vec::new(),
        })?;
        ast.set_source(path_str);
        modules::failing_on_failed_modules(|| {
            self.engine.run_ast_with_scope(scope, &ast).map_err(|e| {
                let hint = self.missing_hint(&e, &source, scope, page);
                let mut err = runtime_error(*e, map_pos);
                if let Some(hint) = hint {
                    err.message = hint;
                }
                self.add_global_hint(&mut err);
                err
            })
        })?;
        // The page's blocks get what the sidecar imported, and the bound modules it used, as a block of the page would.
        let own = own_imports(&ast, prefix, &self.modules, path);
        let carried = imports + own.as_str();
        // A sidecar function never replaces a built-in helper: Rhai prefers a script function to a native one of the
        // same name, so those stay with the sidecar's own code.
        let mut fns = ast.clone_functions_only();
        fns.retain_functions(|_, _, name, _| !helpers::NAMES.contains(&name));
        // The layout gets the sidecar's imports whether or not the sidecar has functions, as it gets its variables.
        if fns.has_functions() || !carried.is_empty() {
            scope.set_or_push(
                SIDECAR_FNS_VAR,
                SidecarFns {
                    ast: fns.has_functions().then(|| std::sync::Arc::new(fns)),
                    imports: carried.as_str().into(),
                    file: path.to_path_buf(),
                },
            );
        }
        if !carried.is_empty() {
            carry_imports(scope, page, carried);
        }
        Ok(())
    }

    /// Runs a whole file and returns its final expression.
    pub fn eval_file(
        &self,
        scope: &mut rhai::Scope<'static>,
        path: &Path,
    ) -> Result<rhai::Dynamic, ScriptError> {
        let ast = self.compile_file(path)?;
        modules::failing_on_failed_modules(|| {
            self.engine
                .eval_ast_with_scope::<rhai::Dynamic>(scope, &ast)
                .map_err(|e| runtime_error(*e, file_span))
        })
    }

    fn compile_file(&self, path: &Path) -> Result<rhai::AST, ScriptError> {
        let path_str = path.display().to_string();
        set_position(&path_str, Span { line: 1, column: 1 }, 0);
        let plain = |message: String, pos: rhai::Position| ScriptError {
            message,
            location: file_span(pos),
            stack: Vec::new(),
        };
        let src = std::fs::read_to_string(path)
            .map_err(|e| plain(e.to_string(), rhai::Position::NONE))?;
        let mut ast = self
            .engine
            .compile(&src)
            .map_err(|e| plain(parse_message(&e), e.position()))?;
        ast.set_source(path_str);
        Ok(ast)
    }
}

fn script_message(message: String) -> ErrorKind {
    ErrorKind::Script(ScriptError {
        message,
        location: None,
        stack: Vec::new(),
    })
}

/// An error for each `.rhai` file directly in the site's or the theme's `includes/`, which holds only includes now.
fn leftover_includes(roots: &Roots) -> Vec<Error> {
    let mut errors = Vec::new();
    for root in std::iter::once(&roots.site).chain(roots.theme.as_ref()) {
        let dir = root.join("includes");
        let mut files = match list_rhai(&dir) {
            Ok(files) => files,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                errors.push(Error::new(dir, e));
                continue;
            }
        };
        files.sort();
        for file in files {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            let message = format!(
                "`includes/{name}` is a module now: move it to `modules/{name}`; a script include goes in a subfolder, like `includes/scripts/table.rhai`"
            );
            errors.push(Error::new(&file, script_message(message)));
        }
    }
    errors
}

/// The message for a Rhai parse error; Rhai's wording for the disabled `eval` doesn't say why it's disabled.
fn parse_message(err: &rhai::ParseError) -> String {
    match err.err_type() {
        rhai::ParseErrorType::BadInput(rhai::LexError::ImproperSymbol(symbol, _)) if symbol == "eval" => {
            "`eval` isn't available in Reuben scripts, so that every script that runs is visible in the site's files; write the code directly instead".to_string()
        }
        other => other.to_string(),
    }
}

fn file_span(pos: rhai::Position) -> Option<Span> {
    pos.line().map(|line| Span {
        line,
        column: pos.position().unwrap_or(1),
    })
}

/// Splits a runtime error into the failing call site, the innermost message and the module call chain.
/// `map_pos` maps the outermost position (the caller's own source); frame positions are within module files.
fn runtime_error(
    mut err: rhai::EvalAltResult,
    map_pos: impl Fn(rhai::Position) -> Option<Span>,
) -> ScriptError {
    let location = map_pos(err.take_position());
    let mut calls: Vec<(String, String, rhai::Position)> = Vec::new();
    let mut inner = err;
    while let rhai::EvalAltResult::ErrorInFunctionCall(name, source, next, _) = inner {
        calls.push((name, source, next.position()));
        inner = *next;
    }
    let overflowed = matches!(inner, rhai::EvalAltResult::ErrorStackOverflow(_));
    let stack = if overflowed {
        Vec::new()
    } else {
        calls
            .into_iter()
            .map(|(function, file, pos)| Frame {
                function,
                file: PathBuf::from(file),
                line: pos.line().unwrap_or(0),
                column: pos.position().unwrap_or(1),
            })
            .collect()
    };
    let message = match inner {
        rhai::EvalAltResult::ErrorStackOverflow(_) => {
            "call depth limit (32) exceeded; a function probably calls itself, directly or through others".to_string()
        }
        other => other.to_string(),
    };
    ScriptError {
        message,
        location,
        stack,
    }
}

/// Applies the output rules: strings are escaped unless `escape` is `None`, `Html` is raw, arrays concatenate,
/// maps are an error.
pub fn to_output(value: rhai::Dynamic, escape: Escape) -> Result<Output, String> {
    if value.is_unit() {
        return Ok(Output::Nothing);
    }
    let mut out = Markup::default();
    let mut html = false;
    write_value(value, escape, &mut out, &mut html)?;
    Ok(if html {
        Output::Html(out)
    } else {
        Output::Text(out.html)
    })
}

/// `html` is set when any `Html` value contributes, which makes the whole output markup.
/// Each `Html` value that has an origin adds the range it occupies in `out.html`.
fn write_value(
    value: rhai::Dynamic,
    escape: Escape,
    out: &mut Markup,
    html: &mut bool,
) -> Result<(), String> {
    let text = |s: String| match escape {
        Escape::Html => escape_output(&s),
        Escape::None => s,
    };
    if value.is_unit() {
        Ok(())
    } else if value.is_string() {
        out.html.push_str(&text(value.into_string()?));
        Ok(())
    } else if value.is::<Html>() {
        *html = true;
        let Html {
            markup,
            origins,
            headings,
        } = value.cast::<Html>();
        let start = out.html.len();
        out.html.push_str(&markup);
        out.origins.extend(
            origins
                .into_iter()
                .map(|(at, origin)| (at.start + start..at.end + start, origin)),
        );
        out.headings
            .extend(headings.into_iter().map(|h| IncludedHeading {
                at: h.at.start + start..h.at.end + start,
                ..h
            }));
        Ok(())
    } else if value.is_array() {
        let items = value.into_array().map_err(|t| t.to_string())?;
        items
            .into_iter()
            .try_for_each(|item| write_value(item, escape, out, html))
    } else if value.is_map() {
        Err("can't output a map; output one of its fields".to_string())
    } else if value.is::<FailedData>() {
        modules::note_reached_failed();
        Err(FailedData::MESSAGE.to_string())
    } else if value.is_int() || value.is_float() || value.is_bool() || value.is_char() {
        out.html.push_str(&text(value.to_string()));
        Ok(())
    } else {
        Err(format!(
            "can't output a value of type {}",
            value.type_name()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval(src: &str) -> Result<Output, ScriptError> {
        let engine = ScriptEngine::new(Path::new("."));
        let mut scope = rhai::Scope::new();
        let block = Block {
            kind: BlockKind::Output,
            source: src.into(),
            span: Span {
                line: 10,
                column: 4,
            },
        };
        engine.eval_block(
            &mut scope,
            &block,
            Path::new("page.md"),
            Path::new("page.md"),
            Escape::Html,
        )
    }
    fn roots(dir: &Path) -> Roots {
        Roots {
            site: dir.to_path_buf(),
            theme: None,
        }
    }

    /// An engine whose `modules/card.rhai` defines `card()` with its `raw` call on line 3.
    fn card_engine() -> (assert_fs::TempDir, ScriptEngine, PathBuf) {
        use assert_fs::prelude::*;
        let dir = assert_fs::TempDir::new().unwrap();
        dir.child("modules/card.rhai")
            .write_str("// a card\nfn card() {\n    raw(\"<a href='/x/'>here</a>\")\n}\n")
            .unwrap();
        let mut engine = ScriptEngine::new(dir.path());
        engine.load_modules(&roots(dir.path())).unwrap();
        let card = dir.path().join("modules/card.rhai");
        (dir, engine, card)
    }

    /// A block that imports the module `name` and runs `call` on it as `m`.
    fn importing(name: &str, call: &str) -> String {
        format!("{{ import \"{name}\" as m; {call} }}")
    }

    fn eval_in(engine: &ScriptEngine, src: &str) -> Output {
        let block = Block {
            kind: BlockKind::Output,
            source: src.into(),
            span: Span::default(),
        };
        let mut scope = rhai::Scope::new();
        engine
            .eval_block(
                &mut scope,
                &block,
                Path::new("page.md"),
                Path::new("page.md"),
                Escape::Html,
            )
            .unwrap()
    }

    #[test]
    fn raw_in_a_module_records_its_line() {
        let (_dir, engine, card) = card_engine();
        let Output::Html(m) = eval_in(&engine, &importing("card", "m::card()")) else {
            panic!("not html")
        };
        assert_eq!(
            m.origins,
            [(
                0..m.html.len(),
                Origin {
                    file: card,
                    line: 3
                }
            )]
        );
    }

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/modules")
            .join(name)
    }

    /// Evaluates `src` as an output block on line 10 of a page, with `site` and `theme` as fixture roots.
    fn eval_with(site: &str, theme: Option<&str>, src: &str) -> Result<Output, ScriptError> {
        let roots = Roots {
            site: fixture(site),
            theme: theme.map(fixture),
        };
        let mut engine = ScriptEngine::new(&roots.site);
        engine.load_modules(&roots).unwrap();
        let mut scope = rhai::Scope::new();
        let block = Block {
            kind: BlockKind::Output,
            source: src.into(),
            span: Span {
                line: 10,
                column: 4,
            },
        };
        engine.eval_block(
            &mut scope,
            &block,
            Path::new("page.md"),
            Path::new("page.md"),
            Escape::Html,
        )
    }

    #[test]
    fn a_module_imports_another() {
        let out = eval_with("theme", None, &importing("card", "m::card(\"<x>\")")).unwrap();
        let Output::Html(m) = out else {
            panic!("not html")
        };
        assert_eq!(m.html, "<article><b>theme &lt;x&gt;</b></article>");
    }

    #[test]
    fn a_theme_module_imports_the_site_module_of_a_name() {
        let src = importing("card", "m::card(\"y\")");
        match eval_with("site", Some("theme"), &src).unwrap() {
            Output::Html(m) => assert!(m.html.contains("<b>site y</b>"), "{m:?}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_relative_import_works_under_a_relative_site_root() {
        let roots = roots(Path::new("tests/fixtures/modules/relative"));
        let mut engine = ScriptEngine::new(&roots.site);
        engine.load_modules(&roots).unwrap();
        let out = eval_in(&engine, &importing("price", "m::total(50)"));
        assert_eq!(out, Output::Text("55".into()));
    }

    #[test]
    fn runaway_recursion_is_a_clean_error() {
        let err = eval_with("loop", None, &importing("ping", "m::ping(0)")).unwrap_err();
        assert_eq!(
            err.message,
            "call depth limit (32) exceeded; a function probably calls itself, directly or through others"
        );
        assert_eq!(err.location.unwrap().line, 10);
    }

    #[test]
    fn module_syntax_error_names_file_and_line() {
        let mut engine = ScriptEngine::new(&fixture("broken"));
        let errs = engine.load_modules(&roots(&fixture("broken"))).unwrap_err();
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].path, fixture("broken/modules/bad.rhai"));
        match &errs[0].kind {
            ErrorKind::Script(e) => assert_eq!(e.location.unwrap().line, 1),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn runtime_error_in_a_module_has_a_frame() {
        let err = eval_with("errors", None, &importing("fail", "m::fail(1)")).unwrap_err();
        assert_eq!(err.location.unwrap().line, 10);
        let frame = &err.stack[0];
        assert_eq!(frame.function, "fail");
        assert!(frame.file.ends_with("fail.rhai"));
        assert_eq!(frame.line, 3);
    }

    #[test]
    fn leftover_include_rhai_in_the_theme_is_an_error() {
        use assert_fs::prelude::*;
        let dir = assert_fs::TempDir::new().unwrap();
        dir.child("t/includes/notes.rhai").touch().unwrap();
        dir.child("t/includes/notes.md").touch().unwrap();
        let mut engine = ScriptEngine::new(dir.path());
        let errs = engine
            .load_modules(&Roots {
                site: dir.path().to_path_buf(),
                theme: Some(dir.path().join("t")),
            })
            .unwrap_err();
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert_eq!(errs[0].path, dir.path().join("t/includes/notes.rhai"));
        assert_eq!(
            errs[0].kind.to_string(),
            "`includes/notes.rhai` is a module now: move it to `modules/notes.rhai`; a script include goes in a subfolder, like `includes/scripts/table.rhai`"
        );
    }

    #[test]
    fn raw_in_a_page_has_no_origin() {
        let (_dir, engine, _) = card_engine();
        let Output::Html(m) = eval_in(&engine, "raw(\"<b>x</b>\")") else {
            panic!("not html")
        };
        assert!(m.origins.is_empty());
    }

    #[test]
    fn array_output_keeps_each_range() {
        let (_dir, engine, card) = card_engine();
        let Output::Html(m) = eval_in(&engine, &importing("card", "[m::card(), \"<\", m::card()]"))
        else {
            panic!("not html")
        };
        let card_len = "<a href='/x/'>here</a>".len();
        let origin = Origin {
            file: card,
            line: 3,
        };
        assert_eq!(m.html, "<a href='/x/'>here</a>&lt;<a href='/x/'>here</a>");
        assert_eq!(
            m.origins,
            [
                (0..card_len, origin.clone()),
                (card_len + 4..2 * card_len + 4, origin)
            ]
        );
    }

    #[test]
    fn no_escape_writes_strings_and_scalars_raw() {
        let engine = ScriptEngine::new(Path::new("."));
        let mut scope = rhai::Scope::new();
        let block = Block {
            kind: BlockKind::Output,
            source: "[\"<a>\", 1, raw(\"<b>\")]".into(),
            span: Span::default(),
        };
        assert_eq!(
            engine
                .eval_block(
                    &mut scope,
                    &block,
                    Path::new("p.json"),
                    Path::new("p.json"),
                    Escape::None
                )
                .unwrap(),
            Output::Html("<a>1<b>".into())
        );
        let block = Block {
            source: "\"<a>\"".into(),
            ..block
        };
        assert_eq!(
            engine
                .eval_block(
                    &mut scope,
                    &block,
                    Path::new("p.json"),
                    Path::new("p.json"),
                    Escape::None
                )
                .unwrap(),
            Output::Text("<a>".into())
        );
    }

    #[test]
    fn strings_are_escaped() {
        assert_eq!(eval("\"<a>\"").unwrap(), Output::Text("&lt;a&gt;".into()));
    }
    #[test]
    fn single_quotes_are_escaped() {
        assert_eq!(eval("\"it's\"").unwrap(), Output::Text("it&#39;s".into()));
    }
    #[test]
    fn html_is_raw() {
        assert_eq!(eval("raw(\"<a>\")").unwrap(), Output::Html("<a>".into()));
    }
    #[test]
    fn arrays_concatenate() {
        assert_eq!(
            eval("[\"a\", raw(\"<b>\"), 3]").unwrap(),
            Output::Html("a<b>3".into())
        );
        assert_eq!(eval("[\"a\", 3]").unwrap(), Output::Text("a3".into()));
    }
    #[test]
    fn unit_outputs_nothing() {
        assert_eq!(eval("()").unwrap(), Output::Nothing);
    }
    #[test]
    fn map_is_an_error() {
        assert!(
            eval("#{ a: 1 }")
                .unwrap_err()
                .message
                .contains("can't output a map")
        );
    }
    #[test]
    fn setup_variables_persist() {
        let engine = ScriptEngine::new(Path::new("."));
        let mut scope = rhai::Scope::new();
        let setup = Block {
            kind: BlockKind::Setup,
            source: "let x = 41;".into(),
            span: Span::default(),
        };
        let out = Block {
            kind: BlockKind::Output,
            source: "x + 1".into(),
            span: Span::default(),
        };
        assert_eq!(
            engine
                .eval_block(
                    &mut scope,
                    &setup,
                    Path::new("p.md"),
                    Path::new("p.md"),
                    Escape::Html
                )
                .unwrap(),
            Output::Nothing
        );
        assert_eq!(
            engine
                .eval_block(
                    &mut scope,
                    &out,
                    Path::new("p.md"),
                    Path::new("p.md"),
                    Escape::Html
                )
                .unwrap(),
            Output::Text("42".into())
        );
    }
    #[test]
    fn error_location_maps_into_the_file() {
        let err = eval("\n  undefined_thing").unwrap_err();
        assert_eq!(
            err.location,
            Some(Span {
                line: 11,
                column: 3
            })
        );
    }
    #[test]
    fn runaway_loop_is_stopped() {
        assert!(eval("loop {}").is_err());
    }
    #[test]
    fn eval_is_disabled() {
        assert!(eval("eval(\"1\")").is_err());
    }
    #[test]
    fn eval_in_a_block_is_explained_at_the_call() {
        let err = eval("let x = 1;\n  eval(\"1\")").unwrap_err();
        assert!(
            err.message.contains("visible in the site's files"),
            "{}",
            err.message
        );
        assert!(!err.message.contains("reserved keyword"), "{}", err.message);
        assert_eq!(
            err.location,
            Some(Span {
                line: 11,
                column: 3
            })
        );
    }
    #[test]
    fn eval_in_a_module_is_explained_at_the_call() {
        use assert_fs::prelude::*;
        let dir = assert_fs::TempDir::new().unwrap();
        dir.child("modules/bad.rhai")
            .write_str("// x\nfn bad() {\n    eval(\"1\")\n}\n")
            .unwrap();
        let mut engine = ScriptEngine::new(dir.path());
        let err = engine.load_modules(&roots(dir.path())).unwrap_err();
        let text = format!("{err:?}");
        assert!(text.contains("visible in the site's files"), "{text}");
        assert!(!text.contains("reserved keyword"), "{text}");
        assert!(
            text.contains("line: 3") && text.contains("column: 5"),
            "{text}"
        );
    }
    #[test]
    fn other_syntax_errors_are_unchanged() {
        let err = eval("1 +").unwrap_err();
        assert!(!err.message.contains("visible in the site's files"));
    }
    #[test]
    fn import_of_an_absolute_path_is_refused() {
        use assert_fs::prelude::*;
        let dir = assert_fs::TempDir::new().unwrap();
        dir.child("m.rhai").write_str("fn f() { 1 }").unwrap();
        let module = dir.path().join("m");
        let src = format!("import {:?} as m; m::f()", module.to_str().unwrap());
        assert!(eval(&src).is_err());
    }
    /// A scope holding a page's module set, binding each `(alias, name)` to the module `name` finds.
    fn bound_scope(engine: &ScriptEngine, bindings: &[(&str, &str)]) -> rhai::Scope<'static> {
        let set = bindings
            .iter()
            .map(|(alias, name)| bindings::Binding {
                alias: (*alias).to_string(),
                key: engine.module_registry().key_for(name, None).unwrap(),
            })
            .collect();
        let mut scope = rhai::Scope::new();
        push_modules(&mut scope, &set);
        scope
    }

    fn eval_bound(
        engine: &ScriptEngine,
        scope: &mut rhai::Scope<'static>,
        src: &str,
    ) -> Result<Output, ScriptError> {
        let block = Block {
            kind: BlockKind::Output,
            source: src.into(),
            span: Span {
                line: 10,
                column: 4,
            },
        };
        engine.eval_block(
            scope,
            &block,
            Path::new("page.md"),
            Path::new("page.md"),
            Escape::Html,
        )
    }

    #[test]
    fn unbound_namespace_is_not_imported() {
        use assert_fs::prelude::*;
        let dir = assert_fs::TempDir::new().unwrap();
        dir.child("modules/bad.rhai")
            .write_str("throw \"bad top level\";\nfn f() { 1 }")
            .unwrap();
        dir.child("modules/price.rhai")
            .write_str("fn f() { 2 }")
            .unwrap();
        let engine = ScriptEngine::new(dir.path());
        let mut scope = bound_scope(&engine, &[("bad", "bad"), ("price", "price")]);
        assert_eq!(
            eval_bound(&engine, &mut scope, "price::f()").unwrap(),
            Output::Text("2".into())
        );
        let err = eval_bound(&engine, &mut scope, "bad::f()").unwrap_err();
        assert!(err.message.contains("bad top level"), "{}", err.message);
    }

    #[test]
    fn first_line_columns_skip_a_non_ascii_prefix() {
        use assert_fs::prelude::*;
        let dir = assert_fs::TempDir::new().unwrap();
        dir.child("modules/café/price.rhai")
            .write_str("fn f() { 2 }")
            .unwrap();
        let engine = ScriptEngine::new(dir.path());
        let mut scope = bound_scope(&engine, &[("price", "café/price")]);
        let err = eval_bound(&engine, &mut scope, " price::nope()").unwrap_err();
        assert_eq!(
            err.location,
            Some(Span {
                line: 10,
                column: 12
            })
        );
        let err = eval_bound(&engine, &mut scope, "price::f() +\n  nope()").unwrap_err();
        assert_eq!(
            err.location,
            Some(Span {
                line: 11,
                column: 3
            })
        );
    }

    #[test]
    fn asset_miss_columns_skip_the_prefix() {
        use assert_fs::prelude::*;
        let dir = assert_fs::TempDir::new().unwrap();
        dir.child("modules/price.rhai")
            .write_str("fn f() { 2 }")
            .unwrap();
        let engine = ScriptEngine::new(dir.path());
        let mut scope = bound_scope(&engine, &[("price", "price")]);
        take_asset_misses();
        let ctx = LinkContext {
            index: Arc::default(),
            page_rel: PathBuf::from("page.md"),
            base_path: String::new(),
            markdown: MarkdownConfig::default(),
            assets: Arc::new(AssetMap::new(false, "")),
        };
        with_link_context(ctx, || {
            eval_bound(&engine, &mut scope, "[price::f(), asset(\"nope.png\")]").unwrap()
        });
        let misses = take_asset_misses();
        assert_eq!(
            misses[0].location,
            Some(Span {
                line: 10,
                column: 17
            })
        );
    }

    #[test]
    fn a_block_imports_a_site_module() {
        use assert_fs::prelude::*;
        let dir = assert_fs::TempDir::new().unwrap();
        dir.child("modules/price.rhai")
            .write_str("fn double(x) { x * 2 }")
            .unwrap();
        let engine = ScriptEngine::new(dir.path());
        let out = eval_in(&engine, "{ import \"price\" as p; p::double(21) }");
        assert_eq!(out, Output::Text("42".into()));
    }
}
