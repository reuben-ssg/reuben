//! The sandboxed Rhai engine that evaluates template blocks and sidecar scripts.

pub mod collection;
pub(crate) mod helpers;
mod includes;
pub(crate) mod lookup;
pub(crate) mod modules;

pub(crate) use lookup::list_rhai;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::assets::{AssetMap, AssetMiss};
use crate::blocks::{Block, BlockKind};
use crate::config::MarkdownConfig;
use crate::doc::{Origin, Span};
use crate::html::escape_output;
use crate::links::PageIndex;
use crate::splice::{Markup, Output};
use crate::template::Escape;

/// Raw markup from `raw` or `markdown`. `origin` is the include line that made it, `None` when a page, layout or
/// sidecar did.
#[derive(Clone)]
pub struct Html {
    pub markup: String,
    pub origin: Option<Origin>,
}

impl Html {
    pub fn new(markup: String) -> Self {
        Self {
            markup,
            origin: None,
        }
    }
}

/// The paths of the include files loaded so far, as the strings Rhai holds as their sources.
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
    /// The source of every include compiled, so a check of what the includes name reads the text that runs.
    include_sources: Vec<String>,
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
    static LINK_CONTEXT: std::cell::RefCell<Option<LinkContext>> = const { std::cell::RefCell::new(None) };
    static ASSET_MISSES: std::cell::RefCell<Vec<RecordedMiss>> = const { std::cell::RefCell::new(Vec::new()) };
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

/// Records `miss` against the call site: the include file and line when `ctx` is in an include, otherwise the file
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
            let location = pos.line().map(|line| Span {
                line: start.line + line - 1,
                column: match (line, pos.position().unwrap_or(1)) {
                    (1, col) => start.column + col - 1,
                    (_, col) => col,
                },
            });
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
    /// Makes `url_for` use the site's `base_url`. Call before loading includes or data.
    pub fn set_base_url(&mut self, base_url: &str) {
        helpers::register_url_for(&mut self.engine, base_url);
    }

    /// Makes `markdown()` follow the site's `[markdown]` wherever it runs, data scripts included.
    /// A page render's `LinkContext` still supplies its own settings. Call before loading includes or data.
    pub fn set_markdown(&mut self, config: &MarkdownConfig) {
        helpers::register_markdown(&mut self.engine, &self.include_files, config.clone());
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
        engine.set_module_resolver(modules::ModuleRegistry::new(lookup::Roots {
            site: site_root.to_path_buf(),
            theme: None,
        }));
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
        let include_files = IncludeFiles::default();
        helpers::register(&mut engine, site_root, &include_files);
        Self {
            engine,
            include_files,
            include_sources: Vec::new(),
        }
    }

    /// Whether the source of any include this engine compiled contains `word`.
    pub(crate) fn includes_mention(&self, word: &str) -> bool {
        self.include_sources.iter().any(|s| s.contains(word))
    }

    pub fn eval_block(
        &self,
        scope: &mut rhai::Scope<'static>,
        block: &Block,
        file: &Path,
        escape: Escape,
    ) -> Result<Output, ScriptError> {
        let file_str = file.display().to_string();
        CURRENT_FILE.with(|f| f.borrow_mut().clone_from(&file_str));
        CURRENT_START.with(|s| s.set(block.span));
        let map_pos = |pos: rhai::Position| {
            let (line, col) = (pos.line()?, pos.position().unwrap_or(1));
            Some(Span {
                line: block.span.line + line - 1,
                column: if line == 1 {
                    block.span.column + col - 1
                } else {
                    col
                },
            })
        };
        let mut ast = self
            .engine
            .compile(&block.source)
            .map_err(|e| ScriptError {
                message: parse_message(&e),
                location: map_pos(e.position()),
                stack: Vec::new(),
            })?;
        ast.set_source(file_str);
        let runtime_err = |e: Box<rhai::EvalAltResult>| runtime_error(*e, map_pos);
        match block.kind {
            BlockKind::Setup => {
                self.engine
                    .run_ast_with_scope(scope, &ast)
                    .map_err(runtime_err)?;
                Ok(Output::Nothing)
            }
            BlockKind::Output => {
                let value = self
                    .engine
                    .eval_ast_with_scope::<rhai::Dynamic>(scope, &ast)
                    .map_err(runtime_err)?;
                to_output(value, escape).map_err(|message| ScriptError {
                    message,
                    location: Some(block.span),
                    stack: Vec::new(),
                })
            }
        }
    }

    pub fn run_file(
        &self,
        scope: &mut rhai::Scope<'static>,
        path: &Path,
    ) -> Result<(), ScriptError> {
        let ast = self.compile_file(path)?;
        self.engine
            .run_ast_with_scope(scope, &ast)
            .map_err(|e| runtime_error(*e, file_span))
    }

    /// Runs a whole file and returns its final expression.
    pub fn eval_file(
        &self,
        scope: &mut rhai::Scope<'static>,
        path: &Path,
    ) -> Result<rhai::Dynamic, ScriptError> {
        let ast = self.compile_file(path)?;
        self.engine
            .eval_ast_with_scope::<rhai::Dynamic>(scope, &ast)
            .map_err(|e| runtime_error(*e, file_span))
    }

    fn compile_file(&self, path: &Path) -> Result<rhai::AST, ScriptError> {
        let path_str = path.display().to_string();
        CURRENT_FILE.with(|f| f.borrow_mut().clone_from(&path_str));
        CURRENT_START.with(|s| s.set(Span { line: 1, column: 1 }));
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

/// Splits a runtime error into the failing call site, the innermost message and the include call chain.
/// `map_pos` maps the outermost position (the caller's own source); frame positions are within include files.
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
            "include call depth limit (32) exceeded; an include probably calls itself".to_string()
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
        let Html { markup, origin } = value.cast::<Html>();
        let start = out.html.len();
        out.html.push_str(&markup);
        if let Some(origin) = origin {
            out.origins.push((start..out.html.len(), origin));
        }
        Ok(())
    } else if value.is_array() {
        let items = value.into_array().map_err(|t| t.to_string())?;
        items
            .into_iter()
            .try_for_each(|item| write_value(item, escape, out, html))
    } else if value.is_map() {
        Err("can't output a map; output one of its fields".to_string())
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
        engine.eval_block(&mut scope, &block, Path::new("page.md"), Escape::Html)
    }
    /// An engine whose `includes/card.rhai` defines `card()` with its `raw` call on line 3.
    fn card_engine() -> (assert_fs::TempDir, ScriptEngine, PathBuf) {
        use assert_fs::prelude::*;
        let dir = assert_fs::TempDir::new().unwrap();
        dir.child("includes/card.rhai")
            .write_str("// a card\nfn card() {\n    raw(\"<a href='/x/'>here</a>\")\n}\n")
            .unwrap();
        let mut engine = ScriptEngine::new(dir.path());
        engine
            .load_includes(&[dir.path().join("includes")])
            .unwrap();
        let card = dir.path().join("includes/card.rhai");
        (dir, engine, card)
    }

    fn eval_in(engine: &ScriptEngine, src: &str) -> Output {
        let block = Block {
            kind: BlockKind::Output,
            source: src.into(),
            span: Span::default(),
        };
        let mut scope = rhai::Scope::new();
        engine
            .eval_block(&mut scope, &block, Path::new("page.md"), Escape::Html)
            .unwrap()
    }

    #[test]
    fn raw_in_an_include_records_its_line() {
        let (_dir, engine, card) = card_engine();
        let Output::Html(m) = eval_in(&engine, "card()") else {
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
        let Output::Html(m) = eval_in(&engine, "[card(), \"<\", card()]") else {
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
                .eval_block(&mut scope, &block, Path::new("p.json"), Escape::None)
                .unwrap(),
            Output::Html("<a>1<b>".into())
        );
        let block = Block {
            source: "\"<a>\"".into(),
            ..block
        };
        assert_eq!(
            engine
                .eval_block(&mut scope, &block, Path::new("p.json"), Escape::None)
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
                .eval_block(&mut scope, &setup, Path::new("p.md"), Escape::Html)
                .unwrap(),
            Output::Nothing
        );
        assert_eq!(
            engine
                .eval_block(&mut scope, &out, Path::new("p.md"), Escape::Html)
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
    fn eval_in_an_include_is_explained_at_the_call() {
        use assert_fs::prelude::*;
        let dir = assert_fs::TempDir::new().unwrap();
        dir.child("includes/bad.rhai")
            .write_str("// x\nfn bad() {\n    eval(\"1\")\n}\n")
            .unwrap();
        let mut engine = ScriptEngine::new(dir.path());
        let err = engine
            .load_includes(&[dir.path().join("includes")])
            .unwrap_err();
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
