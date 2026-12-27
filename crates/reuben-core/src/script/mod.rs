//! The sandboxed Rhai engine that evaluates template blocks and sidecar scripts.

pub(crate) mod bindings;
pub mod collection;
mod error;
pub(crate) mod helpers;
mod hints;
mod imports;
pub(crate) mod include;
mod include_args;
pub(crate) mod lookup;
mod missing;
pub(crate) mod modules;
mod own_lookups;
pub(crate) mod shared_data;
mod sidecar;

pub use error::{Frame, ScriptError};
use error::{file_span, in_file, parse_message, runtime_error, script_message};
pub(crate) use imports::{IMPORTS_VAR, MODULES_VAR, push_modules};
use imports::{carried_imports, carry_imports, imports_for, own_imports};
pub(crate) use lookup::{Roots, list_rhai_tree};
pub use shared_data::PageData;
pub(crate) use shared_data::SHARED_DATA_VAR;
pub(crate) use sidecar::SIDECAR_FNS_VAR;
use sidecar::SidecarFns;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::error::Error;
#[cfg(test)]
use crate::error::ErrorKind;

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
/// the page it lands on renames it to an id unique on the page. `scope` is the byte range of the copy of the include
/// it is in, whose `#id` links are renamed with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncludedHeading {
    pub level: u8,
    pub text: String,
    pub id: String,
    pub at: std::ops::Range<usize>,
    pub scope: std::ops::Range<usize>,
}

/// The paths of the module files compiled so far, as the strings Rhai holds as their sources, with where each one's
/// functions, as compiled, have text its file doesn't.
pub(crate) type IncludeFiles =
    std::sync::Arc<std::sync::RwLock<std::collections::HashMap<String, own_lookups::Inserts>>>;

/// Where a native function a script function can replace comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Native {
    /// One of the functions Reuben registers.
    Helper,
    /// One of Rhai's standard functions.
    BuiltIn,
}

/// Every native function a script calls by name, by name and number of parameters.
pub(crate) type Natives = std::collections::HashMap<(String, usize), Native>;

pub struct ScriptEngine {
    engine: rhai::Engine,
    include_files: IncludeFiles,
    modules: modules::ModuleRegistry,
    includes: Arc<include::IncludeRegistry>,
    natives: Natives,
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
    static CURRENT_PAGE: std::cell::RefCell<Option<std::rc::Rc<Path>>> = const { std::cell::RefCell::new(None) };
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
fn current_page() -> Option<std::rc::Rc<Path>> {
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

/// `pos` in the file being evaluated, when it's that file's code that `ctx` is called from.
fn current_span(ctx: &rhai::NativeCallContext, pos: rhai::Position) -> Option<Span> {
    let here = CURRENT_FILE.with(|f| ctx.call_source().unwrap_or("") == f.borrow().as_str());
    if !here {
        return None;
    }
    let start = CURRENT_START.with(std::cell::Cell::get);
    let prefix = CURRENT_PREFIX.with(std::cell::Cell::get);
    in_file(start, prefix, pos)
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
    let in_include = ctx.call_source().and_then(|source| {
        let files = includes.read().ok()?;
        Some((source, files.get(source)?.clone()))
    });
    let (file, location) = match in_include {
        Some((source, inserts)) => (
            PathBuf::from(source),
            file_span(pos).map(|span| Span {
                column: own_lookups::place(&inserts, span.line, span.column),
                ..span
            }),
        ),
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
            ignore: Default::default(),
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
        include_args::register(&mut engine);
        helpers::register(&mut engine, site_root, &include_files);
        // Every function is registered by now: later calls only register these names again.
        let natives = natives(&engine);
        Self {
            engine,
            include_files,
            modules,
            includes,
            natives,
        }
    }

    /// Looks modules and includes up in `roots` from now on, and compiles every `*.rhai` file under the site's and the theme's
    /// `modules/` so a broken one is reported at load, before any page runs.
    pub(crate) fn load_modules(&mut self, roots: &Roots) -> Result<(), Vec<Error>> {
        self.modules = modules::ModuleRegistry::new(roots.clone(), self.include_files.clone());
        self.engine.set_module_resolver(self.modules.clone());
        let includes = include::IncludeRegistry::new(roots.clone(), self.modules.clone());
        includes.set_markdown(self.includes.markdown());
        includes.copy_site_scope(&self.includes);
        self.includes = Arc::new(includes);
        include::register(&mut self.engine, self.includes.clone());
        helpers::register_load_data(&mut self.engine, &roots.site, roots.ignore.clone());
        // Before any module compiles, so what a block reads covers each module as compiled, whenever it compiles.
        self.modules.scan_methods(&self.engine);
        let mut errors = Vec::new();
        let dirs: Vec<PathBuf> = std::iter::once(&roots.site)
            .chain(roots.theme.as_ref())
            .map(|root| root.join("modules"))
            .collect();
        let mut names = std::collections::BTreeSet::new();
        for dir in &dirs {
            let (files, failed) = list_rhai_tree(dir);
            names.extend(files.into_iter().filter(|rel| {
                roots
                    .ignore
                    .ignores_at(&roots.site, &dir.join(rel))
                    .is_none()
            }));
            for e in failed {
                if e.kind() != std::io::ErrorKind::NotFound {
                    errors.push(Error::new(dir, e));
                }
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
    /// A caller for which `ignored` is true isn't counted.
    pub(crate) fn take_include_failures(&self, ignored: &dyn Fn(&Path) -> bool) -> Vec<Error> {
        self.includes.take_failures(ignored)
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

    /// The names of every property getter the engine has, built-in or registered: the functions named `get$<name>`.
    pub(crate) fn getters(&self) -> std::collections::BTreeSet<String> {
        self.engine
            .collect_fn_metadata(
                None,
                |info| info.metadata.name.strip_prefix("get$").map(str::to_string),
                true,
            )
            .into_iter()
            .collect()
    }

    /// The native functions a script function of the same name and number of parameters replaces.
    pub(crate) fn natives(&self) -> &Natives {
        &self.natives
    }

    /// The name, parameter count and position of each function `source` defines, found with Rhai's lexer since the
    /// syntax tree keeps no position for a function.
    pub(crate) fn fn_names(&self, source: &str) -> Vec<(String, usize, rhai::Position)> {
        use rhai::Token;
        let all = lexed(&self.engine, source);
        let mut tokens = all.into_iter();
        let mut found = Vec::new();
        while let Some((token, _)) = tokens.next() {
            if token != Token::Fn {
                continue;
            }
            // The name is the last identifier before `(`: a method on a type is `fn Type.name(..)`. The lexer reads
            // the `()` of a function without parameters as one token.
            let mut name = None;
            let mut no_params = false;
            for (token, pos) in tokens.by_ref() {
                match token {
                    Token::Identifier(id) => name = Some((id.to_string(), pos)),
                    Token::Period | Token::StringConstant(_) => {}
                    Token::LeftParen => break,
                    Token::Unit => {
                        no_params = true;
                        break;
                    }
                    _ => {
                        name = None;
                        break;
                    }
                }
            }
            let Some((name, pos)) = name else { continue };
            let mut params = 0;
            if !no_params {
                for (token, _) in tokens.by_ref() {
                    match token {
                        Token::Identifier(_) => params += 1,
                        Token::Comma => {}
                        _ => break,
                    }
                }
            }
            found.push((name, params, pos));
        }
        found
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
        struct Restore(Option<std::rc::Rc<Path>>);
        impl Drop for Restore {
            fn drop(&mut self) {
                CURRENT_PAGE.with(|p| *p.borrow_mut() = self.0.take());
            }
        }
        let _page = Restore(CURRENT_PAGE.with(|p| p.borrow_mut().replace(std::rc::Rc::from(page))));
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
            pages: Vec::new(),
        })?;
        ast.set_source(file_str);
        let merged = sidecar_fns.as_ref().and_then(|fns| fns.ast.as_ref());
        if let Some(fns_ast) = merged {
            // The block's own functions win over the sidecar's of the same name and arity.
            ast = fns_ast.merge(&ast);
        }
        shared_data::own_data_before(scope, &ast, &self.modules.methods());
        let result = modules::failing_on_failed_modules(|| {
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
                    pages: Vec::new(),
                }),
                Err(e) => {
                    FAILED_ON_INCLUDE.with(|f| f.set(include::is_include_failure(&e)));
                    let hint = self.missing_hint(&e, &source, scope, Some(page));
                    let mut err = runtime_error(*e, map_pos);
                    if let Some(hint) = hint {
                        err.message = hint;
                    }
                    if let Some(fns) = &sidecar_fns {
                        sidecar::place_frames(&mut err, &fns.placements);
                    }
                    self.modules.place_frames(&mut err.stack);
                    self.add_global_hint(&mut err);
                    Err(err)
                }
            }
        });
        // A block that failed still carries its imports, so one failure doesn't cascade into the later blocks.
        let own = own_imports(&ast, prefix, &self.modules, file);
        if !own.is_empty() {
            carry_imports(scope, file, carried + own.as_str());
        }
        result
    }

    /// Parses `source` as this engine does before running it, for the incremental build's static analysis.
    pub(crate) fn parse(&self, source: &str) -> Result<rhai::AST, rhai::ParseError> {
        self.engine.compile(source)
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
                .map_err(|e| {
                    let mut err = runtime_error(*e, file_span);
                    self.modules.place_frames(&mut err.stack);
                    err
                })
        })
    }

    fn compile_file(&self, path: &Path) -> Result<rhai::AST, ScriptError> {
        let path_str = path.display().to_string();
        set_position(&path_str, Span { line: 1, column: 1 }, 0);
        let plain = |message: String, pos: rhai::Position| ScriptError {
            message,
            location: file_span(pos),
            stack: Vec::new(),
            pages: Vec::new(),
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

/// The native functions a script function can replace, from Rhai's standard packages and from what Reuben registers on
/// `engine`. A function Reuben registers is a helper when its name is one of [`helpers::NAMES`], even where Rhai has a
/// built-in of that name and arity, such as `sort_by/2`. Otherwise one that only adds an overload to a built-in's name
/// and arity, such as `len` on a collection, counts as the built-in.
fn natives(engine: &rhai::Engine) -> Natives {
    let mut natives = built_ins().clone();
    for found in engine.collect_fn_metadata(None, native_key, false) {
        if helpers::NAMES.contains(&found.0.as_str()) {
            natives.insert(found, Native::Helper);
        } else {
            natives.entry(found).or_insert(Native::Helper);
        }
    }
    natives
}

/// The functions of Rhai's standard packages, which never change, so they're collected once per process.
fn built_ins() -> &'static Natives {
    static BUILT_INS: std::sync::OnceLock<Natives> = std::sync::OnceLock::new();
    BUILT_INS.get_or_init(|| {
        rhai::Engine::new()
            .collect_fn_metadata(None, native_key, true)
            .into_iter()
            .map(|found| (found, Native::BuiltIn))
            .collect()
    })
}

/// A function's name and number of parameters, if a call can spell its name: operators and the `get$`, `set$` and
/// `index$` functions behind properties and indexing can't be called by name.
fn native_key(info: rhai::FuncInfo) -> Option<(String, usize)> {
    let meta = info.metadata;
    let mut chars = meta.name.chars();
    let callable = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    callable.then(|| (meta.name.to_string(), meta.num_params))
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
                scope: h.scope.start + start..h.scope.end + start,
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

/// The tokens of `source` as Rhai's lexer reads them, with their positions, up to the end. Comments are left out, and
/// a string with interpolations is read through to its end.
pub(crate) fn lexed(engine: &rhai::Engine, source: &str) -> Vec<(rhai::Token, rhai::Position)> {
    use rhai::Token;
    let (mut lexer, control) = engine.lex(std::iter::once(&source));
    // The parser tells the lexer when an interpolation `${..}` ends and the string goes on; without that, the
    // rest of the string would read as code. Each entry is how deep in braces an open interpolation is.
    let mut open: Vec<usize> = Vec::new();
    let mut all = Vec::new();
    for (token, pos) in lexer.by_ref() {
        match &token {
            // The lexer gives `EOF` for ever once the source runs out.
            Token::EOF => break,
            Token::InterpolatedString(_) => open.push(0),
            Token::LeftBrace | Token::MapStart => {
                if let Some(depth) = open.last_mut() {
                    *depth += 1;
                }
            }
            Token::RightBrace => {
                if let Some(depth) = open.last_mut() {
                    *depth = depth.saturating_sub(1);
                    if *depth == 0 {
                        open.pop();
                        control.borrow_mut().is_within_text = true;
                    }
                }
            }
            _ => {}
        }
        all.push((token, pos));
    }
    all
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
            ignore: Default::default(),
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

    #[test]
    fn loading_modules_reads_their_typed_methods_before_any_file_changes() {
        use assert_fs::prelude::*;
        let dir = assert_fs::TempDir::new().unwrap();
        dir.child("modules/m.rhai")
            .write_str("fn map.poke() {}")
            .unwrap();
        let mut engine = ScriptEngine::new(dir.path());
        engine.load_modules(&roots(dir.path())).unwrap();
        dir.child("modules/m.rhai")
            .write_str("fn map.prod() {}")
            .unwrap();
        assert!(engine.module_registry().methods().contains("poke"));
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
            ignore: Default::default(),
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
