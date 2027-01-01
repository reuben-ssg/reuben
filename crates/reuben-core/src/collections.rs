//! Collections: each top-level `content/` folder, and each set up in `[collections]` over its `folders`, as a sorted
//! list of pages and a tree.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rhai::{Array, Dynamic, Map};

use crate::config::Config;
use crate::doc::Span;
use crate::error::{Error, ErrorKind};
use crate::page::{PreBlock, extra_map, page_map};
use crate::script::ScriptError;
use crate::script::collection::{Collection, compare, sort_array};
use crate::site::{Page, PageKind};

/// A `folders` or `exclude` entry as a path relative to `content/`: a leading `./` and a trailing `/` are dropped, and
/// what's left must be plain folder names separated by `/`.
pub(crate) fn content_path(text: &str) -> Result<PathBuf, String> {
    if text.is_empty() {
        return Err("an entry is empty; name a folder under content/".to_string());
    }
    if text.starts_with('/') || text.contains('\\') {
        return Err(format!(
            "`{text}` must be a path relative to content/, with `/` between names and no leading `/`"
        ));
    }
    let trimmed = text
        .strip_prefix("./")
        .unwrap_or(text)
        .trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(format!(
            "`{text}` is empty once `./` and the trailing `/` are dropped; name a folder under content/"
        ));
    }
    let names: Vec<&str> = trimmed.split('/').collect();
    if names.iter().any(|n| n.is_empty()) {
        return Err(format!("`{text}` has an empty name between two `/`"));
    }
    if names.iter().any(|n| *n == "." || *n == "..") {
        return Err(format!(
            "`{text}` must name a folder under content/ by plain names, without `..` or `.`"
        ));
    }
    Ok(PathBuf::from(trimmed))
}

/// The collections a page is in, by index, and each `where` that failed on it: the config file and the error.
type Found = (Vec<usize>, Vec<(PathBuf, ScriptError)>);

/// One collection: an automatic one per top-level folder of `content/`, or one an entry in `[collections]` sets up.
#[derive(Debug, Clone, PartialEq)]
pub struct Def {
    /// The key in `[collections]`, or the folder's name for an automatic collection.
    pub key: String,
    /// The name scripts use for it.
    pub name: String,
    /// Folders under `content/` it spans, relative to `content/`.
    pub folders: Vec<PathBuf>,
    /// Folders under `content/` left out of it, with everything inside them.
    pub exclude: Vec<PathBuf>,
    pub sort: String,
    /// Whether an entry in `[collections]` sets it up.
    pub configured: bool,
    /// Its `where`, which a page must make `true` to be in it.
    pub(crate) filter: Option<Filter>,
}

/// A collection's `where`, compiled once per load on [`filter_engine`].
#[derive(Clone)]
pub(crate) struct Filter {
    src: String,
    ast: Arc<rhai::AST>,
    /// Whether it can run into a data race, so it runs with copies of `page`.
    can_race: bool,
    engine: Arc<rhai::Engine>,
    /// The config file that sets it, and the line of `where` in it.
    file: PathBuf,
    location: Option<Span>,
}

impl std::fmt::Debug for Filter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Filter")
            .field("src", &self.src)
            .field("file", &self.file)
            .field("location", &self.location)
            .finish()
    }
}

impl PartialEq for Filter {
    fn eq(&self, other: &Self) -> bool {
        (&self.src, &self.file, self.location) == (&other.src, &other.file, other.location)
    }
}

/// The engine `where` runs on: the script engine's limits, no `eval`, no modules, and every variable but `page` an
/// error when the expression compiles.
pub(crate) fn filter_engine() -> rhai::Engine {
    let mut engine = rhai::Engine::new();
    engine.set_max_call_levels(32);
    engine.set_max_operations(1_000_000);
    engine.set_max_expr_depths(64, 32);
    engine.set_max_string_size(10_000_000);
    engine.set_max_strings_interned(0);
    engine.set_max_array_size(100_000);
    engine.set_max_map_size(100_000);
    // `print` and `debug` would write to the terminal from every page, `sleep` could stall the load and `timestamp`
    // would let a page reused from the last load disagree with a clean one.
    for symbol in ["eval", "print", "debug"] {
        engine.disable_symbol(symbol);
    }
    engine.register_fn("sleep", |_: f64| -> RhaiResult {
        Err(unavailable("sleep"))
    });
    engine.register_fn("sleep", |_: i64| -> RhaiResult {
        Err(unavailable("sleep"))
    });
    engine.register_fn("timestamp", || -> RhaiResult {
        Err(unavailable("timestamp"))
    });
    engine.set_strict_variables(true);
    engine.set_module_resolver(rhai::module_resolvers::DummyModuleResolver::new());
    // A `where` that can run into a data race reads its own copies of `page`.
    engine.on_var(|name, _, ctx| Ok(crate::script::retry::resolve(name, &ctx)));
    engine
}

type RhaiResult = Result<(), Box<rhai::EvalAltResult>>;

fn unavailable(name: &str) -> Box<rhai::EvalAltResult> {
    format!("`{name}` isn't available in `where`").into()
}

/// Rhai's message with its position given within the expression, since the error itself points at the config line.
fn where_message(message: impl std::fmt::Display, pos: rhai::Position) -> String {
    match (pos.line(), pos.position()) {
        (Some(1), Some(col)) => format!("{message} at position {col} of `where`"),
        (Some(line), Some(col)) => format!("{message} at line {line}, position {col} of `where`"),
        _ => message.to_string(),
    }
}

/// Where `ast` reads `page.terms`, which `where` doesn't see, so an expression that reads it says why instead of
/// failing on `()` for every page.
fn reads_terms(ast: &rhai::AST) -> Option<rhai::Position> {
    use rhai::{ASTNode, Expr};
    let mut at = None;
    ast.walk(&mut |path: &[ASTNode]| {
        if let Some(ASTNode::Expr(Expr::Dot(chain, ..))) = path.last()
            && let Expr::Variable(var, ..) = &chain.lhs
            && var.2.is_empty()
            && var.1 == "page"
        {
            let first = match &chain.rhs {
                Expr::Dot(next, ..) | Expr::Index(next, ..) => &next.lhs,
                rhs => rhs,
            };
            if let Expr::Property(prop, pos) = first
                && prop.2 == "terms"
            {
                at = Some(*pos);
                return false;
            }
        }
        true
    });
    at
}

/// `where` evaluations, for tests that count them.
#[cfg(test)]
pub(crate) static WHERE_EVALS: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

impl Filter {
    /// The scope every `where` runs in for one page: `page`, as a constant.
    fn scope(page: Map) -> rhai::Scope<'static> {
        let mut scope = rhai::Scope::new();
        scope.push_constant("page", page);
        scope
    }

    fn compile(
        src: &str,
        engine: &Arc<rhai::Engine>,
        file: PathBuf,
        location: Option<Span>,
    ) -> Result<Filter, String> {
        // A variable, not a constant: the optimizer would fold reads of an empty constant map to `()`.
        let mut scope = rhai::Scope::new();
        scope.push("page", Map::new());
        let ast = engine
            .compile_expression_with_scope(&scope, src)
            .map_err(|rhai::ParseError(kind, pos)| where_message(kind, pos))?;
        if let Some(pos) = reads_terms(&ast) {
            return Err(where_message(
                "`where` doesn't see `page.terms`, as term URLs come from pages made once collections are decided; \
                 read the taxonomy field as written, such as `page.tags`",
                pos,
            ));
        }
        Ok(Filter {
            src: src.to_string(),
            can_race: crate::script::retry::can_race(src, &ast),
            ast: Arc::new(ast),
            engine: engine.clone(),
            file,
            location,
        })
    }

    /// Whether the page `scope` holds passes; a failure is the message for every page it fails on the same way.
    fn admits(&self, scope: &mut rhai::Scope, source: &Path) -> Result<bool, String> {
        #[cfg(test)]
        WHERE_EVALS.lock().unwrap().push(source.to_path_buf());
        let _ = source;
        let value: Dynamic = crate::script::retry::guarded(self.can_race, scope, |scope| {
            self.engine.eval_ast_with_scope(scope, &self.ast)
        })
        .map_err(|mut e| {
            let pos = e.take_position();
            where_message(e, pos)
        })?;
        // Without the type, so pages that give different ones are one error.
        value
            .as_bool()
            .map_err(|_| "`where` must give true or false".to_string())
    }
}

/// The collections a page is in: their keys, and the names scripts use for them, each sorted. Pages in the same
/// collections share one copy.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Memberships {
    pub keys: Arc<[String]>,
    pub names: Arc<[String]>,
    /// Each `where` that failed on the page: the config file and the error, reported when the page is in the build.
    pub(crate) failed: Vec<(PathBuf, ScriptError)>,
    /// The collections and the page's `draft` these were worked out for, so a page reused from the last load keeps
    /// them without running `where` again.
    stamp: Option<(u64, bool)>,
}

impl Memberships {
    /// The memberships of a page that shows the collections of the page these are for without being in them: it has
    /// none of their keys, so it is never an item and repeats no `where` failure, and their names, which
    /// `page.collections` reads.
    pub(crate) fn names_only(&self) -> Self {
        Memberships {
            keys: Arc::from([]),
            names: Arc::clone(&self.names),
            failed: Vec::new(),
            stamp: None,
        }
    }
}

impl Def {
    /// Whether the page at `rel`, relative to `content/`, is under one of the folders and none of the exclusions.
    fn contains(&self, rel: &Path) -> bool {
        self.folders.iter().any(|f| rel.starts_with(f))
            && !self.exclude.iter().any(|e| rel.starts_with(e))
    }
}

/// Every collection of a site, in key order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Defs(Vec<Def>);

impl Defs {
    pub fn iter(&self) -> impl Iterator<Item = &Def> {
        self.0.iter()
    }

    pub fn get(&self, key: &str) -> Option<&Def> {
        self.0.iter().find(|d| d.key == key)
    }

    /// Gives each page that can join a collection its [`Memberships`]: every collection with a folder the page is
    /// under, no `exclude` it is under, and a `where` it passes. A page whose memberships were worked out for these
    /// collections and its `draft` keeps them. A page in a folder for which `broken` is true is in no collection with a
    /// `where`, and its failures aren't reported: its `_dir.toml` already is, and its defaults are missing.
    pub(crate) fn assign(
        &self,
        pages: &mut [Page],
        config: &Config,
        broken: &(dyn Fn(&Path) -> bool + Sync),
    ) {
        use rayon::prelude::*;
        let print = crate::incremental::snapshot::defs_print(self);
        let found: Vec<Option<Found>> = pages
            .par_iter()
            .map(|page| {
                if !joins_collection(page)
                    || page.memberships.stamp == Some((print, page.draft_excluded))
                {
                    return None;
                }
                let broken = broken(page.rel.parent().unwrap_or(Path::new("")));
                Some(self.found(page, config, broken))
            })
            .collect();
        let mut shared: HashMap<Vec<usize>, Memberships> = HashMap::new();
        for (page, found) in pages.iter_mut().zip(found) {
            let Some((found, failed)) = found else {
                if !joins_collection(page) {
                    page.memberships = Memberships::default();
                }
                continue;
            };
            let mut memberships = shared
                .entry(found)
                .or_insert_with_key(|found| {
                    let keys: Vec<String> = found.iter().map(|&i| self.0[i].key.clone()).collect();
                    let mut names: Vec<String> =
                        found.iter().map(|&i| self.0[i].name.clone()).collect();
                    names.sort();
                    Memberships {
                        keys: keys.into(),
                        names: names.into(),
                        failed: Vec::new(),
                        stamp: None,
                    }
                })
                .clone();
            memberships.failed = failed;
            memberships.stamp = Some((print, page.draft_excluded));
            page.memberships = memberships;
        }
    }

    /// The keys of the collections `page` would be in at `rel`, relative to `content/`, with a `where` it fails, or
    /// that fails on it, left out. `mv` reads this for a page's new place.
    pub(crate) fn keys_for(&self, page: &Page, rel: &Path, config: &Config) -> Vec<String> {
        if !joins_collection(page) {
            return Vec::new();
        }
        let found = self.found_at(page, rel, config, false).0;
        found.into_iter().map(|i| self.0[i].key.clone()).collect()
    }

    /// The collections `page` is in, by index, and each `where` that failed on it.
    fn found(&self, page: &Page, config: &Config, broken: bool) -> Found {
        self.found_at(page, &page.rel, config, broken)
    }

    /// [`Self::found`], for `page` at `rel` instead of its own place.
    fn found_at(&self, page: &Page, rel: &Path, config: &Config, broken: bool) -> Found {
        let mut scope: Option<Option<rhai::Scope>> = None;
        let mut failed = Vec::new();
        let mut found = Vec::new();
        for (i, def) in self.0.iter().enumerate() {
            if !def.contains(rel) {
                continue;
            }
            let Some(filter) = &def.filter else {
                found.push(i);
                continue;
            };
            if broken {
                continue;
            }
            // Front matter scripts can't see is reported on the page itself, by the build.
            let Some(scope) = scope.get_or_insert_with(|| {
                crate::page::where_map(page, config).ok().map(Filter::scope)
            }) else {
                continue;
            };
            match filter.admits(scope, &page.source) {
                Ok(true) => found.push(i),
                Ok(false) => {}
                Err(message) => failed.push((
                    filter.file.clone(),
                    ScriptError {
                        message: format!("`where` of collection `{}`: {message}", def.key),
                        location: filter.location,
                        stack: Vec::new(),
                        pages: vec![page.key().owned()],
                    },
                )),
            }
        }
        (found, failed)
    }

    /// The collections of a site whose walk of `content/` found `dirs`, every folder below it, relative to
    /// `content/`, ignored ones left out. Each problem the config's own checks can't see is reported, and the entry
    /// with it is left out.
    pub(crate) fn resolve(
        root: &Path,
        config: &Config,
        dirs: &BTreeSet<PathBuf>,
    ) -> (Defs, Vec<Error>) {
        let tops: BTreeSet<String> = dirs
            .iter()
            .filter(|d| d.components().count() == 1)
            .map(|d| d.to_string_lossy().into_owned())
            .collect();
        let keys: BTreeSet<&String> = tops.iter().chain(config.collections.keys()).collect();
        let mut defs = Vec::new();
        let mut errors = Vec::new();
        let engine = Arc::new(filter_engine());
        for key in keys {
            let entry = config.collections.get(key);
            let top = tops.contains(key);
            let mut failed = false;
            let mut fail = |field: Option<&str>, message: String| {
                failed = true;
                let at = field.map_or_else(
                    || format!("collections.{key}"),
                    |f| format!("collections.{key}.{f}"),
                );
                let message = match field {
                    Some(f) => format!("`{}`: {message}", config.shown(&["collections", key, f])),
                    None => message,
                };
                errors.push(Error::new(
                    config.blame(root, &at),
                    ErrorKind::Config(message),
                ));
            };
            let Some(entry) = entry else {
                defs.push(Def {
                    key: key.clone(),
                    name: key.clone(),
                    folders: vec![PathBuf::from(key)],
                    exclude: Vec::new(),
                    sort: String::new(),
                    configured: false,
                    filter: None,
                });
                continue;
            };
            // Compiled first, so an entry with other problems still reports its own.
            let filter = match &entry.filter {
                Some(src) => {
                    let at = format!("collections.{key}.where");
                    let file = config.blame(root, &at);
                    let in_file = config.source_paths.get(&at).cloned().unwrap_or(at);
                    let line = std::fs::read_to_string(&file).ok().and_then(|text| {
                        crate::locate::line_of(&text, crate::locate::Format::Toml, &in_file)
                    });
                    let location = line.map(|line| Span { line, column: 1 });
                    match Filter::compile(src, &engine, file, location) {
                        Ok(filter) => Some(filter),
                        Err(message) => {
                            fail(Some("where"), message);
                            None
                        }
                    }
                }
                None => None,
            };
            if entry.layout.is_some() && !top {
                fail(
                    Some("layout"),
                    "only a collection named after a top-level folder of content/ can set `layout`, since a page's \
                     layout comes from its top-level folder's collection"
                        .to_string(),
                );
            }
            let folders: Vec<PathBuf> = match &entry.folders {
                // The config's own checks report the bad entries.
                Some(list) => list.iter().filter_map(|f| content_path(f).ok()).collect(),
                None if top => vec![PathBuf::from(key)],
                None => {
                    let under = Path::new("content").join(key);
                    // An entry an include table supplies has no `[collections.<key>]` header to point at.
                    let included = config
                        .source_paths
                        .keys()
                        .any(|k| k.starts_with(&format!("collections.{key}.")));
                    let header = match included {
                        true => format!("the collection `{key}` this file sets up"),
                        false => format!("`[collections.{}]`", crate::config::dotted(&[key])),
                    };
                    let message = match config.ignore.ignores(&under) {
                        Some(glob) => format!(
                            "{header} names `{}`, which is ignored by `ignore` (`{glob}`), so the build never reads it; add `folders`",
                            under.display()
                        ),
                        None => format!("{header} isn't a folder under content/; add `folders`"),
                    };
                    fail(None, message);
                    continue;
                }
            };
            let found = |field: &str,
                         path: &Path,
                         fail: &mut dyn FnMut(Option<&str>, String)|
             -> bool {
                let under = Path::new("content").join(path);
                if let Some(glob) = config.ignore.ignores(&under) {
                    fail(
                        Some(field),
                        format!(
                            "`{}` is ignored by `ignore` (`{glob}`), so the build never reads it",
                            under.display()
                        ),
                    );
                    return false;
                }
                if !dirs.contains(path) {
                    fail(
                        Some(field),
                        format!("`{}` isn't a folder under content/", path.display()),
                    );
                    return false;
                }
                true
            };
            let mut kept = Vec::new();
            let mut missing = Vec::new();
            for folder in &folders {
                if !found("folders", folder, &mut fail) {
                    missing.push(folder);
                    continue;
                }
                if let Some(outer) = folders
                    .iter()
                    .find(|o| *o != folder && folder.starts_with(o))
                {
                    fail(
                        Some("folders"),
                        format!(
                            "`{}` is inside `{}`, so its pages would be listed twice; keep only `{}`",
                            folder.display(),
                            outer.display(),
                            outer.display()
                        ),
                    );
                    continue;
                }
                kept.push(folder.clone());
            }
            let mut exclude = Vec::new();
            for text in &entry.exclude {
                let Ok(path) = content_path(text) else {
                    continue;
                };
                if folders.contains(&path) {
                    fail(
                        Some("exclude"),
                        format!(
                            "`{}` leaves out the whole folder; remove it from `folders`",
                            path.display()
                        ),
                    );
                    continue;
                }
                // Under a folder already reported missing, it adds nothing.
                if missing.iter().any(|f| path.starts_with(f)) {
                    continue;
                }
                if !folders.iter().any(|f| path.starts_with(f)) {
                    fail(
                        Some("exclude"),
                        format!(
                            "`{}` isn't inside any of the collection's `folders`",
                            path.display()
                        ),
                    );
                    continue;
                }
                if found("exclude", &path, &mut fail) {
                    exclude.push(path);
                }
            }
            if failed {
                continue;
            }
            defs.push(Def {
                key: key.clone(),
                name: entry.name.clone().unwrap_or_else(|| key.clone()),
                folders: kept,
                exclude,
                sort: entry.sort.clone().unwrap_or_default(),
                configured: true,
                filter,
            });
        }
        errors.extend(configured_clashes(root, config));
        (Defs(defs), errors)
    }
}

/// Two `[collections]` entries with one public name, each pair reported once on the entry that sets `name`. These
/// are checked whether or not the entries resolve; a clash with an automatic collection depends on its pages, so the
/// build reports those.
fn configured_clashes(root: &Path, config: &Config) -> Vec<Error> {
    let mut first: HashMap<&str, &String> = HashMap::new();
    let mut errors = Vec::new();
    for (key, entry) in &config.collections {
        let name = entry.name.as_deref().unwrap_or(key);
        let Some(prev) = first.get(name).copied() else {
            first.insert(name, key);
            continue;
        };
        let at = if entry.name.is_some() { key } else { prev };
        errors.push(Error::new(
            config.blame(root, &format!("collections.{at}.name")),
            clash_message(name, &entry_shown(prev), &entry_shown(key)),
        ));
    }
    errors
}

pub(crate) fn entry_shown(key: &str) -> String {
    format!("`[collections.{}]`", crate::config::dotted(&[key]))
}

fn shown(def: &Def) -> String {
    match def.configured {
        true => entry_shown(&def.key),
        false => format!("the folder `content/{}`", def.key),
    }
}

pub(crate) fn clash_message(name: &str, a: &str, b: &str) -> ErrorKind {
    ErrorKind::Config(format!(
        "two collections are named \"{name}\": {a} and {b}; give one another `name`"
    ))
}

/// The first folder under `content/` when the page is inside one; root-level files belong to no collection.
pub fn collection_of(rel: &Path) -> Option<String> {
    let mut parts = rel.components();
    let first = parts.next()?;
    parts.next()?;
    Some(first.as_os_str().to_string_lossy().into_owned())
}

/// The name scripts use for the page's collection, or `""` for none.
pub fn public_name(rel: &Path, config: &Config) -> String {
    collection_of(rel).map_or_else(String::new, |folder| {
        config
            .collections
            .get(&folder)
            .and_then(|c| c.name.clone())
            .unwrap_or(folder)
    })
}

/// [`public_name`] for a page that is in no collection itself, such as one a `generate` file makes: `""` unless the
/// collection of its top-level folder exists, because the config sets it up or a page is in it. The flag says it
/// exists only through drafts, so only in a build with drafts.
pub(crate) fn public_name_if_built(
    rel: &Path,
    pages: &[Page],
    defs: &Defs,
    config: &Config,
) -> (String, bool) {
    let Some(folder) = collection_of(rel) else {
        return (String::new(), false);
    };
    let Some(def) = defs.iter().find(|def| def.key == folder) else {
        return (String::new(), false);
    };
    let mut members = pages
        .iter()
        .filter(|p| p.memberships.keys.contains(&def.key));
    let published = def.configured || members.clone().any(|p| !p.draft_excluded);
    if published || members.next().is_some() {
        (public_name(rel, config), !published)
    } else {
        (String::new(), false)
    }
}

/// The default layout configured for the page's collection.
pub fn layout_of<'a>(rel: &Path, config: &'a Config) -> Option<&'a str> {
    config
        .collections
        .get(&collection_of(rel)?)?
        .layout
        .as_deref()
}

/// Markdown pages and `.html` templates under `content/` are collection members; other templates are not.
pub(crate) fn joins_collection(page: &Page) -> bool {
    // A generator is a pattern for pages, not a page, and the pages it makes join nothing, so a collection never
    // depends on data and a generator over one can't feed back into it. A file split into numbered pages joins once,
    // through its first.
    if page.from_static || page.generator.is_some() || page.is_derived() {
        return false;
    }
    match page.kind {
        PageKind::Markdown => true,
        PageKind::Template { .. } => page.rel.extension().is_some_and(|e| e == "html"),
    }
}

/// Whether `page` is an item of some collection, so other pages may read its summary and toc.
pub(crate) fn is_member(page: &Page) -> bool {
    !page.memberships.keys.is_empty()
}

/// Which collections' items a render can read, and so builds: each member's item takes a parse of its own for its
/// summary and toc.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum CollectionsRead {
    /// No script names `collections`, and no page is made from a collection's members or split over them.
    #[default]
    None,
    /// No script names `collections`, so only the pages made from a collection's members or split over them read
    /// items, their own members': the items of these collections, by key.
    Of(BTreeSet<String>),
    /// A script names `collections`, so it can read any item.
    All,
}

/// Which items a render can read, and so builds: collection members' items, and the items of the pages that carry
/// the terms of a taxonomy whose terms are read, which list their pages as collections list theirs.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ItemsRead {
    pub collections: CollectionsRead,
    /// The taxonomies whose terms' pages are read, by name: every declared one when a script names `taxonomies`,
    /// else those a `generate` or `paginate` file takes its items from.
    pub taxonomies: BTreeSet<String>,
}

/// No collection, for [`ItemsRead::only`].
static NO_KEYS: BTreeSet<String> = BTreeSet::new();

impl ItemsRead {
    /// What a load reads: every collection when a script names `collections`, and every taxonomy when one names
    /// `taxonomies`, else the collections and taxonomies the generators and paginated files among `pages` take their
    /// items from.
    pub(crate) fn of_sources(
        collections_named: bool,
        taxonomies_named: bool,
        pages: &[Page],
        defs: &Defs,
        config: &Config,
    ) -> Self {
        let sources = || {
            pages.iter().flat_map(|p| {
                let generated = p.generator.as_deref().map(|g| &g.from);
                let paginated = p.paginate.as_deref().map(|s| &s.from);
                generated.into_iter().chain(paginated)
            })
        };
        let collections = if collections_named {
            CollectionsRead::All
        } else {
            let names: BTreeSet<&str> = sources()
                .filter_map(|from| match from {
                    crate::frontmatter::Source::Collection(name) => Some(&**name),
                    crate::frontmatter::Source::Data(_)
                    | crate::frontmatter::Source::Taxonomy(_)
                    | crate::frontmatter::Source::Item(_) => None,
                })
                .collect();
            // A source takes the first collection of its name, but members of a later one only gain an item.
            let keys: BTreeSet<String> = defs
                .iter()
                .filter(|d| names.contains(d.name.as_str()))
                .map(|d| d.key.clone())
                .collect();
            if keys.is_empty() {
                CollectionsRead::None
            } else {
                CollectionsRead::Of(keys)
            }
        };
        let taxonomies = if taxonomies_named {
            config.taxonomies.keys().cloned().collect()
        } else {
            sources()
                .filter_map(|from| match from {
                    crate::frontmatter::Source::Taxonomy(name) => Some(&**name),
                    crate::frontmatter::Source::Data(_)
                    | crate::frontmatter::Source::Collection(_)
                    | crate::frontmatter::Source::Item(_) => None,
                })
                .filter(|name| config.taxonomies.contains_key(*name))
                .map(str::to_string)
                .collect()
        };
        ItemsRead {
            collections,
            taxonomies,
        }
    }

    /// Every collection's items, with their summaries and tocs, and no taxonomy's.
    pub(crate) fn every_collection() -> Self {
        ItemsRead {
            collections: CollectionsRead::All,
            taxonomies: BTreeSet::new(),
        }
    }

    /// [`ItemsRead::every_collection`], with the taxonomies `self` reads.
    pub(crate) fn with_every_collection(&self) -> Self {
        ItemsRead {
            collections: CollectionsRead::All,
            taxonomies: self.taxonomies.clone(),
        }
    }

    /// Whether any item is read.
    pub(crate) fn any(&self) -> bool {
        !matches!(self.collections, CollectionsRead::None) || !self.taxonomies.is_empty()
    }

    /// Whether `page`'s item is read: as a member of a collection whose items are read, or as a page that carries
    /// a term of a taxonomy whose terms are read.
    pub(crate) fn reads(&self, page: &Page) -> bool {
        self.reads_member(page) || self.carried(page)
    }

    /// Whether `page`'s item is read as a member of a collection whose items are read, which is all that what a page
    /// reads of `collections` depends on.
    pub(crate) fn reads_member(&self, page: &Page) -> bool {
        match &self.collections {
            CollectionsRead::None => false,
            CollectionsRead::Of(keys) => page.memberships.keys.iter().any(|k| keys.contains(k)),
            CollectionsRead::All => is_member(page),
        }
    }

    /// Whether `page` carries a term of a taxonomy whose terms are read.
    pub(crate) fn carried(&self, page: &Page) -> bool {
        !self.taxonomies.is_empty()
            && page
                .terms
                .as_ref()
                .is_some_and(|t| t.carries_any(&self.taxonomies))
    }

    /// The collections whose items are built, `None` for all of them. Reading none builds them all without the
    /// summaries and tocs nothing reads, unless a taxonomy's terms are read, which takes those and only its pages'.
    fn only(&self) -> Option<&BTreeSet<String>> {
        match &self.collections {
            CollectionsRead::Of(keys) => Some(keys),
            CollectionsRead::None if !self.taxonomies.is_empty() => Some(&NO_KEYS),
            CollectionsRead::None | CollectionsRead::All => None,
        }
    }
}

/// The source of every item a session's terms held that was copied rather than moved into the next terms, for tests
/// that count them.
#[cfg(test)]
pub(crate) static TERM_ITEMS_COPIED: std::sync::Mutex<Vec<std::path::PathBuf>> =
    std::sync::Mutex::new(Vec::new());

/// The source of every page an item was built for, for tests that count them.
#[cfg(test)]
pub(crate) static ITEMS_BUILT: std::sync::Mutex<Vec<std::path::PathBuf>> =
    std::sync::Mutex::new(Vec::new());

/// Builds every collection from the pages that are in a build with or without `drafts`. Callers exclude drafts
/// first in a build without them. A collection that can't be built is reported and left out; the others are still
/// returned.
pub fn build(pages: &[&Page], defs: &Defs, config: &Config, drafts: bool) -> (Map, Vec<Error>) {
    build_with(pages, defs, config, true, drafts)
}

/// [`build`], with each item's `toc` and `summary` left empty unless `pre_block` is set, for a render where no script
/// can read them. With it set, a member parsed for neither yet is parsed here.
pub(crate) fn build_with(
    pages: &[&Page],
    defs: &Defs,
    config: &Config,
    pre_block: bool,
    drafts: bool,
) -> (Map, Vec<Error>) {
    let read = if pre_block {
        ItemsRead::every_collection()
    } else {
        ItemsRead::default()
    };
    let (out, errors, _) = build_reusing(pages, defs, config, &read, Built::default(), drafts);
    (out, errors)
}

/// What a render's collections were built from, so the next render can take every item and every collection whose
/// inputs are unchanged instead of building it again: on a large site that reads `collections`, building them all
/// is most of what a one-page rebuild allocates.
#[derive(Default)]
pub struct Built {
    /// Each page's item, by source, with the print of what it was built from.
    items: HashMap<PathBuf, (u128, Map)>,
    /// Each collection, by key, with the print of its definition and its items.
    collections: HashMap<String, (u128, Dynamic)>,
    /// The print of each item, by source, that only [`Built::taxonomies`] holds, its terms having taken it.
    in_terms: HashMap<PathBuf, u128>,
    /// The terms of the taxonomies whose terms are read, as a session's last render built them.
    pub(crate) taxonomies: Option<KeptTerms>,
}

/// The terms a session's render built, kept for the next render to take whole while what they are made from is as
/// it was, or else to take its carriers' items from.
pub(crate) struct KeptTerms {
    /// The print of what the terms were made from, as [`crate::taxonomy::Taxonomies::print`] gives it.
    pub print: u128,
    pub terms: Map,
    /// Every carrier's item once, which the terms list by position.
    pub items: Arc<Array>,
    /// Each item's position in `items`, by source.
    pub at: HashMap<PathBuf, u32>,
}

impl KeptTerms {
    /// The items and their positions, taken from the terms, which are dropped: the items are moved out of an array
    /// nothing else holds rather than copied.
    pub(crate) fn into_items(self) -> (Array, HashMap<PathBuf, u32>) {
        drop(self.terms);
        let items = Arc::try_unwrap(self.items).unwrap_or_else(|shared| {
            #[cfg(test)]
            TERM_ITEMS_COPIED
                .lock()
                .unwrap()
                .extend(self.at.keys().cloned());
            shared.as_ref().clone()
        });
        (items, self.at)
    }
}

impl Built {
    /// The item built for the page at `source`, as its collections list it.
    pub fn item(&self, source: &Path) -> Option<&Map> {
        self.items.get(source).map(|(_, map)| map)
    }

    /// The print of what the item for the page at `source` was built from, `None` when it has none.
    pub(crate) fn print(&self, source: &Path) -> Option<u128> {
        self.items
            .get(source)
            .map(|(print, _)| *print)
            .or_else(|| self.in_terms.get(source).copied())
    }

    /// The item built for the page at `source`, taken out for the terms to hold, when nothing else will read it.
    pub(crate) fn take(&mut self, source: &Path) -> Option<Map> {
        let (print, map) = self.items.remove(source)?;
        self.in_terms.insert(source.to_path_buf(), print);
        Some(map)
    }

    /// Whether the item for the page at `source` is one that only the last render's terms hold.
    pub(crate) fn in_terms(&self, source: &Path) -> bool {
        self.in_terms.contains_key(source)
    }
}

impl std::fmt::Debug for Built {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Built")
            .field("items", &self.items.len())
            .field("collections", &self.collections.len())
            .finish()
    }
}

/// Feeds formatted text to a hasher, so a print needs no string.
struct Feed<'h>(&'h mut xxhash_rust::xxh3::Xxh3Default);

impl std::fmt::Write for Feed<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0.update(s.as_bytes());
        Ok(())
    }
}

fn print_of(args: std::fmt::Arguments<'_>) -> u128 {
    let mut hasher = xxhash_rust::xxh3::Xxh3Default::new();
    let _ = std::fmt::write(&mut Feed(&mut hasher), args);
    hasher.digest128()
}

/// A print of a value that is never changed once made, worked out once and kept beside it. A copy starts empty, as
/// the copy may be changed, and any two compare equal and show the same, so the value compares and shows as before.
#[derive(Default)]
pub(crate) struct PrintCache(std::sync::OnceLock<u128>);

impl PrintCache {
    /// The print, worked out by `print` the first time.
    pub(crate) fn get_or(&self, print: impl FnOnce() -> u128) -> u128 {
        *self.0.get_or_init(print)
    }
}

impl Clone for PrintCache {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for PrintCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for PrintCache {}

impl std::fmt::Debug for PrintCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PrintCache")
    }
}

/// The print of everything [`page_map`] reads to make `page`'s item in a build with or without `drafts`, and the
/// item's `summary`. The front matter's, the toc's and the summary's prints are kept with the page's early parse, so a
/// page a load takes from the last one, which keeps its parse, isn't printed again.
fn item_print(page: &Page, config: &Config, early: &PreBlock, drafts: bool) -> u128 {
    let print_front_matter = || print_of(format_args!("{:?}", page.front_matter));
    let front_matter =
        if page.instance.is_none() && page.pager.as_ref().is_none_or(|p| p.number.get() == 1) {
            early.front_matter_print.get_or(print_front_matter)
        } else {
            print_front_matter()
        };
    let early = early
        .print
        .get_or(|| print_of(format_args!("{:?}", (&early.toc, &early.summary))));
    print_of(format_args!(
        "{:?}",
        (
            page.terms.as_ref().map(|t| t.hash(drafts)),
            &page.rel,
            front_matter,
            page.draft_excluded,
            &page.route.url,
            &page.slug,
            &page.memberships.names,
            public_name(&page.rel, config),
            early,
        )
    ))
}

/// `page`'s item made afresh from `early`, its early parse, with its `summary`.
fn fresh_item(page: &Page, config: &Config, early: &PreBlock, drafts: bool) -> Result<Map, Error> {
    #[cfg(test)]
    ITEMS_BUILT.lock().unwrap().push(page.source.clone());
    let mut map = page_map(page, config, &early.toc, drafts)?;
    map.insert("summary".into(), early.summary.clone().into());
    Ok(map)
}

/// `page`'s item made afresh, as a build that reads items makes it, or why it can't be made.
pub(crate) fn item_for(page: &Page, config: &Config, drafts: bool) -> Result<Map, Error> {
    fresh_item(page, config, &page.pre_block(config.markdown.math), drafts)
}

/// [`build_with`], taking from `prev` each item and each collection whose print is unchanged. The collections and
/// items built come back for the next render; a page whose item can't be made is reported each time. Items carry
/// their `toc` and `summary` unless `read` reads none, and when it names the collections read, only theirs are
/// built, the others reported as [`check`] reports them. The pages that carry a read taxonomy's terms get items too,
/// for the terms to list.
pub(crate) fn build_reusing<'p>(
    pages: &[&'p Page],
    defs: &Defs,
    config: &Config,
    read: &ItemsRead,
    mut prev: Built,
    drafts: bool,
) -> (Map, Vec<Error>, Built) {
    let pre_block = read.any();
    let only = read.only();
    let mut skipped: Vec<&Page> = Vec::new();
    let math = config.markdown.math;
    let unread = PreBlock::default();
    let mut out = Map::new();
    let mut errors = Vec::new();
    let mut next = Built::default();
    // A page in several collections is one item in each, built once.
    let mut items: HashMap<&'p Path, (u128, Option<Map>)> = HashMap::new();
    let mut seen: HashMap<&str, &Def> = HashMap::new();
    // Where the last render's terms hold each item they took. A page that isn't a member of a read collection leaves
    // its item there while its print is unchanged, for this render's terms to take.
    let prev_at = prev.taxonomies.as_ref().map(|t| &t.at);
    let mut in_terms: HashMap<&'p Path, u128> = HashMap::new();
    let mut make = |page: &'p Page,
                    member: bool,
                    items: &mut HashMap<&'p Path, (u128, Option<Map>)>,
                    in_terms: &mut HashMap<&'p Path, u128>,
                    errors: &mut Vec<Error>| {
        items.entry(page.source.as_path()).or_insert_with(|| {
            let early = if pre_block {
                page.pre_block(math)
            } else {
                std::borrow::Cow::Borrowed(&unread)
            };
            let print = item_print(page, config, &early, drafts);
            if let Some((kept, map)) = prev.items.remove(&page.source)
                && kept == print
            {
                return (print, Some(map));
            }
            if !member
                && prev.in_terms.get(&page.source) == Some(&print)
                && prev_at.is_some_and(|at| at.contains_key(&page.source))
            {
                in_terms.insert(page.source.as_path(), print);
                return (print, None);
            }
            match fresh_item(page, config, &early, drafts) {
                Ok(map) => (print, Some(map)),
                Err(e) => {
                    errors.push(e);
                    (print, None)
                }
            }
        });
    };
    errors.extend(where_failures(pages));
    for (def, group) in groups(pages, defs) {
        if only.is_some_and(|keys| !keys.contains(&def.key)) {
            match seen.get(def.name.as_str()) {
                Some(prev) => errors.extend(duplicate_name(prev, def)),
                None => {
                    seen.insert(def.name.as_str(), def);
                }
            }
            skipped.extend(group);
            continue;
        }
        for page in &group {
            make(page, true, &mut items, &mut in_terms, &mut errors);
        }
        let rows: Vec<(&Path, u128, Option<&Map>)> = group
            .iter()
            .map(|page| {
                let (print, item) = &items[page.source.as_path()];
                (page.rel.as_path(), *print, item.as_ref())
            })
            .collect();
        let shown: Vec<(&Path, Option<u128>)> = rows
            .iter()
            .map(|&(rel, print, item)| (rel, item.map(|_| print)))
            .collect();
        let print = print_of(format_args!(
            "{:?}",
            (&def.name, &def.folders, &def.sort, &shown)
        ));
        let collection = match prev.collections.remove(&def.key) {
            Some((kept, collection)) if kept == print => collection,
            _ => {
                let entries: Vec<(&Path, Map)> = rows
                    .iter()
                    .filter_map(|&(rel, _, item)| Some((rel, item?.clone())))
                    .collect();
                let mut list: Array = entries
                    .iter()
                    .map(|(_, m)| Dynamic::from(m.clone()))
                    .collect();
                sort_array(&mut list, &def.sort);
                let tree = collection_tree(def, &entries);
                Dynamic::from(Collection::new(list, tree_map(&tree)))
            }
        };

        if let Some(prev) = seen.get(def.name.as_str()) {
            errors.extend(duplicate_name(prev, def));
        } else {
            seen.insert(def.name.as_str(), def);
            out.insert(def.name.as_str().into(), collection.clone());
        }
        next.collections
            .insert(def.key.clone(), (print, collection));
    }
    // A term lists the pages that carry it as a collection lists its members, whether or not they are in one.
    for page in pages.iter().filter(|p| read.carried(p)) {
        make(page, false, &mut items, &mut in_terms, &mut errors);
    }
    let mut checked = std::collections::HashSet::new();
    for page in skipped {
        if !items.contains_key(page.source.as_path()) && checked.insert(page.source.as_path()) {
            errors.extend(extra_map(page).err());
        }
    }
    next.items = items
        .into_iter()
        .filter_map(|(source, (print, item))| Some((source.to_path_buf(), (print, item?))))
        .collect();
    next.in_terms = in_terms
        .into_iter()
        .map(|(source, print)| (source.to_path_buf(), print))
        .collect();
    next.taxonomies = prev.taxonomies.take();
    (out, errors, next)
}

/// The errors [`build_with`] reports, without building any item, for a render where no script can read
/// `collections`.
pub(crate) fn check(pages: &[&Page], defs: &Defs) -> Vec<Error> {
    let mut seen: HashMap<&str, &Def> = HashMap::new();
    let mut errors: Vec<Error> = where_failures(pages).collect();
    let mut checked = std::collections::HashSet::new();
    for (def, group) in groups(pages, defs) {
        for page in group {
            if checked.insert(page.source.as_path()) {
                errors.extend(extra_map(page).err());
            }
        }
        match seen.get(def.name.as_str()) {
            Some(prev) => errors.extend(duplicate_name(prev, def)),
            None => {
                seen.insert(def.name.as_str(), def);
            }
        }
    }
    errors
}

/// Each `where` that failed on a page of the build; one that fails on several pages is merged into one error when
/// errors are sorted.
pub(crate) fn where_failures<'p>(pages: &'p [&Page]) -> impl Iterator<Item = Error> + 'p {
    pages.iter().flat_map(|page| {
        page.memberships
            .failed
            .iter()
            .map(|(file, e)| Error::new(file.clone(), ErrorKind::Script(Box::new(e.clone()))))
    })
}

/// Each collection that exists in this build with its members, in `pages` order: every configured collection, even
/// with no member, and each automatic one with a member.
fn groups<'d, 'p>(pages: &[&'p Page], defs: &'d Defs) -> Vec<(&'d Def, Vec<&'p Page>)> {
    defs.iter()
        .filter_map(|def| {
            let group: Vec<&Page> = pages
                .iter()
                .filter(|p| p.memberships.keys.contains(&def.key))
                .copied()
                .collect();
            (def.configured || !group.is_empty()).then_some((def, group))
        })
        .collect()
}

/// A collection's tree: its folder's, for one folder, or a node titled with its name holding each folder's, in
/// `folders` order.
fn collection_tree(def: &Def, entries: &[(&Path, Map)]) -> TreeNode {
    match def.folders.as_slice() {
        [one] => tree_node(one, entries, &def.sort),
        many => TreeNode {
            title: def.name.clone(),
            url: String::new(),
            path: String::new(),
            is_dir: true,
            page: None,
            children: many
                .iter()
                .map(|f| tree_node(f, entries, &def.sort))
                .collect(),
        },
    }
}

/// A clash between an automatic collection and another, which only the build can see; [`configured_clashes`] reports
/// those between two entries.
fn duplicate_name(prev: &Def, def: &Def) -> Option<Error> {
    (!(prev.configured && def.configured)).then(|| {
        Error::new(
            "reuben.toml",
            clash_message(&def.name, &shown(prev), &shown(def)),
        )
    })
}

struct TreeNode {
    title: String,
    url: String,
    path: String,
    is_dir: bool,
    page: Option<Map>,
    children: Vec<TreeNode>,
}

fn text(map: &Map, key: &str) -> String {
    map.get(key)
        .and_then(|v| v.clone().into_string().ok())
        .unwrap_or_default()
}

fn joined(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// A folder node: taken from its `index.md` when it has one, with the other pages and subfolders as children.
fn tree_node(dir: &Path, entries: &[(&Path, Map)], sort: &str) -> TreeNode {
    let mut index = None;
    let mut children = Vec::new();
    let mut subdirs: BTreeMap<String, Vec<(&Path, Map)>> = BTreeMap::new();
    for (rel, map) in entries {
        let Ok(below) = rel.strip_prefix(dir) else {
            continue;
        };
        let mut parts = below.components();
        let first = parts
            .next()
            .map(|c| c.as_os_str().to_string_lossy().into_owned());
        match (first, parts.next()) {
            (Some(file), None) if file == "index.md" => index = Some(map.clone()),
            (Some(_), None) => children.push(TreeNode {
                title: text(map, "title"),
                url: text(map, "url"),
                path: text(map, "path"),
                is_dir: false,
                page: Some(map.clone()),
                children: Vec::new(),
            }),
            (Some(sub), Some(_)) => subdirs.entry(sub).or_default().push((rel, map.clone())),
            _ => {}
        }
    }
    for (sub, rows) in subdirs {
        children.push(tree_node(&dir.join(sub), &rows, sort));
    }
    children.sort_by(|a, b| compare(sort, a.page.as_ref(), &a.path, b.page.as_ref(), &b.path));

    match index {
        Some(map) => TreeNode {
            title: text(&map, "title"),
            url: text(&map, "url"),
            path: text(&map, "path"),
            is_dir: true,
            page: Some(map),
            children,
        },
        None => TreeNode {
            title: dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            url: String::new(),
            path: joined(dir),
            is_dir: true,
            page: None,
            children,
        },
    }
}

fn tree_map(node: &TreeNode) -> Map {
    let mut map = Map::new();
    map.insert("title".into(), node.title.clone().into());
    map.insert("url".into(), node.url.clone().into());
    map.insert("path".into(), node.path.clone().into());
    map.insert("is_dir".into(), node.is_dir.into());
    let children: Array = node
        .children
        .iter()
        .map(|c| Dynamic::from(tree_map(c)))
        .collect();
    map.insert("children".into(), children.into());
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frontmatter::FrontMatter;
    use crate::route::route_for_page;
    use std::path::PathBuf;

    fn page(rel: &str, description: Option<&str>, body: &str) -> Page {
        Page {
            kind: PageKind::Markdown,
            from_static: false,
            source: PathBuf::from("content").join(rel),
            front_matter: FrontMatter {
                title: "T".into(),
                draft: false,
                description: description.map(Into::into),
                date: None,
                layout: None,
                weight: None,
                slug: None,
                address: None,
                extra: Default::default(),
            },
            body: body.into(),
            body_line: 1,
            rel: PathBuf::from(rel),
            sidecar: None,
            route: route_for_page(Path::new(rel), true),
            slug: Path::new(rel)
                .file_stem()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            dated: false,
            redirects: None,
            front_matter_sources: Default::default(),
            draft_excluded: false,
            memberships: Default::default(),
            scripts: Default::default(),
            pre_block: None,
            modules: Default::default(),
            own_modules: None,
            rules: reuben_a11y::RuleSet::all(),
            instance: None,
            generator: None,
            paginate: None,
            pager: None,
            terms: None,
        }
    }

    fn config() -> Config {
        let mut collections = std::collections::BTreeMap::new();
        collections.insert(
            "posts".to_string(),
            crate::config::CollectionConfig {
                name: Some("blog".into()),
                ..Default::default()
            },
        );
        Config {
            title: "T".into(),
            base_url: String::new(),
            theme: None,
            params: toml::Table::new(),
            collections,
            taxonomies: Default::default(),
            sitemap: false,
            trailing_slash: true,
            css: Default::default(),
            markdown: Default::default(),
            assets: Default::default(),
            redirects: Default::default(),
            a11y: reuben_a11y::RuleSet::all(),
            sources: Default::default(),
            source_paths: Default::default(),
            files: Vec::new(),
            ignore: Default::default(),
        }
    }

    #[test]
    fn collection_of_is_first_folder() {
        assert_eq!(
            collection_of(Path::new("posts/a.md")).as_deref(),
            Some("posts")
        );
        assert_eq!(
            collection_of(Path::new("posts/x/a.md")).as_deref(),
            Some("posts")
        );
        assert_eq!(collection_of(Path::new("index.md")), None);
    }

    #[test]
    fn summary_prefers_description_then_first_paragraph() {
        let p = page("guide/v.md", Some("Tone."), "Other.");
        assert_eq!(p.pre_block(false).summary, "Tone.");
        let p = page("guide/v.md", None, "Intro {{ x }} text.\n\nMore");
        assert_eq!(p.pre_block(false).summary, "Intro text.");
    }

    #[test]
    fn check_reports_what_a_build_reports() {
        // `posts` is named "blog", over the automatic collection of `blog/`: a clash only the build can see.
        let config = config();
        let mut pages = [
            page("posts/a.md", None, "x"),
            page("blog/b.md", None, "x"),
            page("guide/c.md", None, "x"),
        ];
        let dirs = ["posts", "blog", "guide"].map(PathBuf::from).into();
        let (defs, errors) = Defs::resolve(Path::new("/site"), &config, &dirs);
        assert!(errors.is_empty(), "{errors:?}");
        defs.assign(&mut pages, &config, &|_| false);
        let pages: Vec<&Page> = pages.iter().collect();
        let (_, built) = build_with(&pages, &defs, &config, false, false);
        let checked = check(&pages, &defs);
        let messages =
            |errors: &[Error]| errors.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(messages(&checked), messages(&built));
        assert_eq!(checked.len(), 1, "{checked:?}");
        assert!(
            checked[0]
                .to_string()
                .contains("named \"blog\": the folder `content/blog` and `[collections.posts]`"),
            "{checked:?}"
        );
    }

    #[test]
    fn page_knows_its_collection() {
        let p = page("posts/a.md", None, "x");
        let map = crate::page::page_map(&p, &config(), &[], false).unwrap();
        assert_eq!(map["collection"].clone().into_string().unwrap(), "blog");
        let p = page("index.md", None, "x");
        let map = crate::page::page_map(&p, &config(), &[], false).unwrap();
        assert_eq!(map["collection"].clone().into_string().unwrap(), "");
    }

    /// What `where = src` gives on `page`: whether it admits the page, or the error.
    fn run_where(src: &str, page: &Page) -> Result<bool, String> {
        let engine = Arc::new(filter_engine());
        let filter = Filter::compile(src, &engine, PathBuf::from("reuben.toml"), None)?;
        let map = crate::page::where_map(page, &config()).unwrap();
        filter.admits(&mut Filter::scope(map), &page.source)
    }

    fn featured(value: bool) -> Page {
        let mut p = page("blog/a.md", None, "x");
        Arc::make_mut(&mut p.front_matter.extra)
            .insert("featured".into(), serde_json::Value::Bool(value));
        p
    }

    #[test]
    fn a_where_that_is_true_admits() {
        assert_eq!(
            run_where("page.featured == true", &featured(true)),
            Ok(true)
        );
        assert_eq!(
            run_where("page.featured == true", &featured(false)),
            Ok(false)
        );
    }

    #[test]
    fn a_missing_field_is_unit() {
        let p = page("blog/a.md", None, "x");
        assert_eq!(run_where("page.featured == true", &p), Ok(false));
        assert_eq!(run_where("page.featured == ()", &p), Ok(true));
    }

    #[test]
    fn where_sees_no_toc_or_collections() {
        let p = page("blog/a.md", None, "# A\n");
        assert_eq!(
            run_where(
                "page.toc == () && page.collections == () && page.title == \"T\"",
                &p
            ),
            Ok(true)
        );
    }

    #[test]
    fn a_statement_is_a_compile_error() {
        assert!(run_where("let x = 1; x", &featured(true)).is_err());
    }

    #[test]
    fn an_unknown_variable_is_a_compile_error() {
        let e = run_where("data.x == 1", &featured(true)).unwrap_err();
        assert!(e.contains("data"), "{e}");
    }

    #[test]
    fn a_syntax_error_is_a_compile_error() {
        assert!(run_where("page.x ==", &featured(true)).is_err());
    }

    #[test]
    fn a_non_bool_is_an_error() {
        let e = run_where("page.title", &featured(true)).unwrap_err();
        assert_eq!(e, "`where` must give true or false");
    }

    #[test]
    fn a_runtime_error_is_an_error() {
        let e = run_where("page.weight * 2 > 6", &featured(true)).unwrap_err();
        assert!(e.contains("Function not found"), "{e}");
    }

    #[test]
    fn helpers_are_not_available() {
        let e = run_where("url_for(\"@/a.md\") != \"\"", &featured(true)).unwrap_err();
        assert!(e.contains("url_for"), "{e}");
    }

    #[test]
    fn a_constant_page_is_not_folded_away() {
        let mut p = page("blog/a.md", None, "x");
        p.front_matter.weight = Some(5);
        assert_eq!(run_where("page.weight * 2 > 6", &p), Ok(true));
    }

    #[test]
    fn where_cannot_print_sleep_or_read_the_clock() {
        for src in ["print(\"x\") == ()", "debug(1) == ()"] {
            let e = run_where(src, &featured(true)).unwrap_err();
            assert!(e.contains("disabled"), "{src}: {e}");
        }
        for (src, name) in [
            ("sleep(1.0) == ()", "sleep"),
            ("sleep(1) == ()", "sleep"),
            ("Fn(\"sleep\").call(1.0) == ()", "sleep"),
            ("timestamp() == ()", "timestamp"),
        ] {
            let e = run_where(src, &featured(true)).unwrap_err();
            assert!(
                e.contains(&format!("`{name}` isn't available")),
                "{src}: {e}"
            );
        }
    }

    #[test]
    fn a_position_is_given_within_the_expression() {
        let e = run_where("page.weight * 2 > 6", &featured(true)).unwrap_err();
        assert!(e.ends_with("at position 13 of `where`"), "{e}");
        let e = run_where("page.x ==", &featured(true)).unwrap_err();
        assert!(e.contains("of `where`") && !e.contains("(line"), "{e}");
    }
}
