//! `include(name)` and `include(name, map)`: render a Markdown or script include in a scope of its own.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use rhai::{ASTNode, Dynamic, Engine, Expr, Map, NativeCallContext, Position, Scope};

use super::helpers::{fragment_config, render_markdown_fragment};
use super::lookup::{self, Kind, Roots};
use super::{Html, SavedPosition, in_file, parse_message, runtime_error, set_position, to_output};
use crate::blocks::{self, Block, BlockKind};
use crate::config::MarkdownConfig;
use crate::doc::{Document, Span};
use crate::links::relative_links;
use crate::markdown;
use crate::splice::{self, Output};
use crate::template::Escape;

/// How deeply includes may nest before the render is stopped as a loop.
const MAX_DEPTH: usize = 32;

thread_local! {
    static DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// Finds include files and renders them with the site's `site` and `data`.
pub(crate) struct IncludeRegistry {
    roots: Roots,
    /// Each root as given, with its canonical form, so a canonical include path can be named the way the site is.
    real_roots: Vec<(PathBuf, PathBuf)>,
    /// What a render outside a page uses; a page render's link context supplies its own.
    markdown: RwLock<MarkdownConfig>,
    site: RwLock<(Map, Map)>,
}

impl IncludeRegistry {
    pub(crate) fn new(roots: Roots) -> Self {
        let real_roots = std::iter::once(&roots.site)
            .chain(roots.theme.as_ref())
            .filter_map(|given| Some((given.clone(), given.canonicalize().ok()?)))
            .collect();
        Self {
            roots,
            real_roots,
            markdown: RwLock::default(),
            site: RwLock::default(),
        }
    }

    /// The `site` and `data` every include render sees.
    pub(crate) fn set_site_scope(&self, site: Map, data: Map) {
        *self.site.write().unwrap_or_else(|e| e.into_inner()) = (site, data);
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

    /// `real`, a canonical path, under its root as the site gave it.
    fn shown(&self, real: &Path) -> PathBuf {
        self.real_roots
            .iter()
            .find_map(|(given, root)| Some(given.join(real.strip_prefix(root).ok()?)))
            .unwrap_or_else(|| real.to_path_buf())
    }

    /// `real` relative to the site or theme root, with `/` separators, for messages.
    fn named(&self, real: &Path) -> String {
        self.real_roots
            .iter()
            .find_map(|(_, root)| real.strip_prefix(root).ok())
            .map_or_else(
                || real.display().to_string(),
                |rest| {
                    rest.components()
                        .map(|c| c.as_os_str().to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("/")
                },
            )
    }

    /// Renders the include `name`, named in `from`, with `args` as its `include` map.
    fn render(
        &self,
        engine: &Engine,
        name: &str,
        args: Map,
        from: Option<&Path>,
    ) -> Result<Html, String> {
        check_args(engine, name, &args)?;
        let real = lookup::find(&self.roots, Kind::Include, name, from).map_err(|e| e.0)?;
        let named = self.named(&real);
        let is_markdown = match real.extension().and_then(|e| e.to_str()) {
            Some("md") => true,
            Some("rhai") => false,
            _ => {
                return Err(format!(
                    "`{named}` isn't an include: an include is a `.md` or `.rhai` file"
                ));
            }
        };
        let file = self.shown(&real).display().to_string();
        let source = std::fs::read_to_string(&real).map_err(|e| format!("`{named}`: {e}"))?;
        let _depth = Depth::enter()?;
        let _saved = SavedPosition::save();
        let mut scope = self.scope(args.clone());
        let include = Include {
            engine,
            named: &named,
            file: &file,
            args: &args,
        };
        let config = fragment_config(&self.markdown());
        let markup = if is_markdown {
            include.markdown(&source, &mut scope, &config)?
        } else {
            include.script(&source, &mut scope, &config)?
        };
        Ok(Html::new(markup))
    }

    /// A fresh scope holding only `include`, `site` and `data`.
    fn scope(&self, args: Map) -> Scope<'static> {
        let (site, data) = self.site.read().unwrap_or_else(|e| e.into_inner()).clone();
        let mut scope = Scope::new();
        scope.push_constant("include", args);
        scope.push_constant("site", site);
        scope.push_constant("data", data);
        scope
    }
}

/// Counts one level of include nesting on this thread for as long as it lives.
struct Depth;

impl Depth {
    fn enter() -> Result<Self, String> {
        let depth = DEPTH.with(Cell::get);
        if depth >= MAX_DEPTH {
            return Err(format!(
                "include depth limit ({MAX_DEPTH}) exceeded; an include probably includes itself, directly or through others"
            ));
        }
        DEPTH.with(|d| d.set(depth + 1));
        Ok(Self)
    }
}

impl Drop for Depth {
    fn drop(&mut self) {
        DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

/// One include file being rendered.
struct Include<'a> {
    engine: &'a Engine,
    /// The file relative to its root, for messages.
    named: &'a str,
    /// The file as the site names it, which is the source its code runs under.
    file: &'a str,
    args: &'a Map,
}

impl Include<'_> {
    fn at(&self, line: Option<usize>, message: &str) -> String {
        match line {
            Some(line) => format!("in `{}` at line {line}: {message}", self.named),
            None => format!("in `{}`: {message}", self.named),
        }
    }

    fn markdown(
        &self,
        source: &str,
        scope: &mut Scope<'static>,
        config: &MarkdownConfig,
    ) -> Result<String, String> {
        let first = source
            .lines()
            .next()
            .map(|l| l.trim_start_matches('\u{feff}'));
        if matches!(first, Some("---" | "+++")) {
            return Err(format!(
                "`{}` starts with front matter, which an include can't have; pass values in the `include()` map instead",
                self.named
            ));
        }
        let math = config.math;
        let ranges = crate::page::code_ranges(source, math);
        let extracted = blocks::extract(source, 1, &ranges)
            .map_err(|e| self.at(Some(e.span.line), &e.message))?;
        let mut doc = markdown::parse_extracted(&extracted, 1, math);
        let mut outputs = Vec::with_capacity(extracted.blocks.len());
        let mut errors = Vec::new();
        for block in &extracted.blocks {
            match self.block(scope, block) {
                Ok(out) => outputs.push(out),
                Err(e) => {
                    errors.push(e);
                    outputs.push(Output::Nothing);
                }
            }
        }
        if !errors.is_empty() {
            return Err(errors.join("; "));
        }
        splice::splice(&mut doc, &outputs, &extracted.map.lines());
        self.check_links(&doc, true)?;
        render_markdown_fragment(doc, config).map_err(|e| self.at(None, &e))
    }

    fn block(&self, scope: &mut Scope<'static>, block: &Block) -> Result<Output, String> {
        set_position(self.file, block.span, 0);
        let line = |pos: Position| in_file(block.span, 0, pos).map(|s| s.line);
        let mut ast = self
            .engine
            .compile(&block.source)
            .map_err(|e| self.at(line(e.position()), &parse_message(&e)))?;
        ast.set_source(self.file);
        self.check_reads(&ast, line)?;
        let result = match block.kind {
            BlockKind::Setup => self.engine.run_ast_with_scope(scope, &ast).map(|()| None),
            BlockKind::Output => self
                .engine
                .eval_ast_with_scope::<Dynamic>(scope, &ast)
                .map(Some),
        };
        match result {
            Ok(None) => Ok(Output::Nothing),
            Ok(Some(value)) => {
                to_output(value, Escape::Html).map_err(|e| self.at(Some(block.span.line), &e))
            }
            Err(e) => {
                let err = runtime_error(*e, |pos| in_file(block.span, 0, pos));
                Err(self.at(err.location.map(|s| s.line), &err.message))
            }
        }
    }

    /// A script include's last expression, as markup: `raw()` output as it is, anything else as Markdown.
    fn script(
        &self,
        source: &str,
        scope: &mut Scope<'static>,
        config: &MarkdownConfig,
    ) -> Result<String, String> {
        let start = Span { line: 1, column: 1 };
        set_position(self.file, start, 0);
        let line = |pos: Position| pos.line();
        let mut ast = self
            .engine
            .compile(source)
            .map_err(|e| self.at(line(e.position()), &parse_message(&e)))?;
        ast.set_source(self.file);
        self.check_reads(&ast, line)?;
        let value = self
            .engine
            .eval_ast_with_scope::<Dynamic>(scope, &ast)
            .map_err(|e| {
                let err = runtime_error(*e, |pos| in_file(start, 0, pos));
                self.at(err.location.map(|s| s.line), &err.message)
            })?;
        let text = if value.is::<Html>() {
            return Ok(value.cast::<Html>().markup);
        } else if value.is_string() {
            value.into_string().unwrap_or_default()
        } else {
            match to_output(value, Escape::Html).map_err(|e| self.at(None, &e))? {
                Output::Html(m) => return Ok(m.html),
                Output::Text(text) => text,
                Output::Nothing => return Ok(String::new()),
            }
        };
        let doc = markdown::parse_with(&text, 1, config.math);
        // Lines in the returned Markdown aren't lines of the file, so none are given.
        self.check_links(&doc, false)?;
        render_markdown_fragment(doc, config).map_err(|e| self.at(None, &e))
    }

    /// An error naming every relative link in `doc`: an include lands on many pages, so there's nothing to be relative to.
    fn check_links(&self, doc: &Document, lines: bool) -> Result<(), String> {
        let errors: Vec<String> = relative_links(doc)
            .into_iter()
            .map(|(span, url)| {
                self.at(
                    lines.then_some(span.line),
                    &format!(
                        "link `{url}` is relative, but an include has no page of its own for it to be relative to; use a source link (`@/guide/rules.md`), a root-relative URL (`/guide/rules/`), an external URL or a `#fragment`"
                    ),
                )
            })
            .collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    /// An error for the first `include.<key>` in `ast` whose key the call didn't pass, before any of it runs.
    fn check_reads(
        &self,
        ast: &rhai::AST,
        line: impl Fn(Position) -> Option<usize>,
    ) -> Result<(), String> {
        match missing_read(ast, self.args) {
            None => Ok(()),
            Some((key, pos)) => Err(format!(
                "`{}`{} reads `include.{key}`, but the call passes no `{key}`; to leave it empty on purpose, pass `{key}: ()`",
                self.named,
                line(pos).map_or_else(String::new, |l| format!(" line {l}")),
            )),
        }
    }
}

/// The first property read of the `include` variable in `ast` that `args` has no key for, with its position.
fn missing_read(ast: &rhai::AST, args: &Map) -> Option<(String, Position)> {
    let mut found = None;
    ast.walk(&mut |path: &[ASTNode]| {
        let Some(ASTNode::Expr(Expr::Dot(dot, _, _))) = path.last() else {
            return true;
        };
        let Expr::Variable(var, _, _) = &dot.lhs else {
            return true;
        };
        if var.1 != "include" || !var.2.is_empty() {
            return true;
        }
        // In `include.a.b` or `include.a[0]` the read of `a` heads a nested chain.
        let head = match &dot.rhs {
            Expr::Dot(next, ..) | Expr::Index(next, ..) => &next.lhs,
            other => other,
        };
        if let Expr::Property(prop, pos) = head
            && !args.contains_key(prop.2.as_str())
        {
            found = Some((prop.2.to_string(), *pos));
            return false;
        }
        true
    });
    found
}

/// An error naming the first value in `args`, however deep, that an include can't take.
fn check_args(engine: &Engine, name: &str, args: &Map) -> Result<(), String> {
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
    match args.iter().find_map(|(k, v)| first_bad(v, k.to_string())) {
        None => Ok(()),
        Some((path, type_name)) => Err(format!(
            "`include(\"{name}\")` can't pass `{path}`: it holds a value of type {}, and an include takes only strings, numbers, booleans, characters, `()`, arrays and maps",
            engine.map_type_name(type_name)
        )),
    }
}

/// Adds `include(name)` and `include(name, map)`, which render through `registry`.
pub(crate) fn register(engine: &mut Engine, registry: Arc<IncludeRegistry>) {
    let one = registry.clone();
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
                call(&registry, &ctx, name, args)
            },
        );
}

fn call(
    registry: &IncludeRegistry,
    ctx: &NativeCallContext,
    name: &str,
    args: Map,
) -> Result<Html, Box<rhai::EvalAltResult>> {
    let from = ctx
        .call_source()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(super::current_file);
    registry
        .render(ctx.engine(), name, args, from.as_deref())
        .map_err(Into::into)
}
