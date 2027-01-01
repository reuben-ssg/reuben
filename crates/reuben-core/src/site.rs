//! Loading a site from disk and building it.

use std::collections::hash_map;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use rayon::prelude::*;
use walkdir::WalkDir;

use std::borrow::Cow;
use std::num::NonZeroU32;
use std::ops::Range;
use std::sync::{Arc, Mutex};

use reuben_a11y::{LocalLink, Rule, RuleSet};

use crate::address::{Categories, Facts, Pattern, check_slug, date_prefix, page_stem};
use crate::assets::{self, AssetMap};
use crate::check::{self, Finding, TreeReport};
use crate::collections;
use crate::config::{self, Config};
use crate::css::{self, CssInput, CssJob, CssTemplates, is_css, is_partial_css};
use crate::data::{self, SiteData};
use crate::dirs::{self, DirDefaults};
use crate::error::{Error, ErrorKind, Item};
use crate::frontmatter::{self, FrontMatter, GenerateSpec, PaginateSpec};
use crate::ignore::Ignore;
use crate::incremental::changes::PagerHash;
use crate::lastmod;
use crate::layout::Layouts;
use crate::links::{AnchorRequest, Generator, LinkProblem, PageIndex, Target};
use crate::output::{Output, OutputFile, Stage, check_out_dir, finish_atomic, prepare_staging};
use crate::page::{Failed, PreBlock};
use crate::redirects;
use crate::route::{Route, route_for_address, route_for_page, route_for_template};
use crate::scan::{self, ScanCache};
use crate::script::bindings::{self, ModuleSet};
use crate::script::helpers::url_for;
use crate::script::modules::{ModuleRegistry, watch_failed_modules};
use crate::script::{Html, LinkContext, Roots, ScriptEngine, take_asset_misses, with_link_context};
use crate::sitemap;
use crate::template::{self, Escape};
use crate::theme::{PageShell, builtin_page};
use crate::{html, layout, markdown, page, splice};

/// The marker Reuben 0.3.0 wrote inside every output directory, where static hosts served it. Newer builds write
/// `.<out>.reuben-output` beside the output instead, and only recognise this one so that an old output is still
/// replaced.
pub const OUTPUT_MARKER: &str = ".reuben-output";

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PageKind {
    Markdown,
    Template { escape: Escape },
}

#[derive(Debug)]
pub struct Page {
    pub kind: PageKind,
    /// Found under `static/`: no folder defaults, and never part of a collection.
    pub from_static: bool,
    pub source: PathBuf,
    pub front_matter: FrontMatter,
    /// Raw Markdown after the front matter, with blocks unevaluated. Shared, so pages built from one file hold one copy.
    pub body: Arc<str>,
    /// 1-based line in `source` where `body` starts.
    pub body_line: usize,
    /// Path relative to `content/`.
    pub rel: PathBuf,
    /// The sibling `<stem>.rhai`, if present.
    pub sidecar: Option<PathBuf>,
    /// The folder scripts the `_dir.toml` files above the page name, outermost first, as paths under the site root.
    /// Pages read in one load share one list per folder.
    pub scripts: Arc<[PathBuf]>,
    pub route: Route,
    /// What scripts see as `page.slug`: front matter `slug`, else the file name without its date prefix.
    pub slug: String,
    /// A date prefix moved the page from the URL 0.6 gave it, [`Page::dated_url`], and neither its own `slug` nor an
    /// `address` is in effect for it. A flag rather than the URL, as every page carries it and few are moved.
    pub dated: bool,
    /// The addresses that redirect to the page, `None` when it has none and nothing to warn about. Boxed, as nearly
    /// every page has none.
    pub redirects: Option<Box<PageRedirects>>,
    /// The file that set each front matter value, keyed by dotted path. Shared, as `body` is.
    pub front_matter_sources: Arc<BTreeMap<String, PathBuf>>,
    /// Hidden from normal builds: the page or a folder above it is a draft.
    pub draft_excluded: bool,
    /// The collections the page is in.
    pub memberships: collections::Memberships,
    /// The rules checked on this page: the config's, minus the page's own `a11y.disable`.
    pub rules: RuleSet,
    /// Parsed at load for a collection member when some script may read `collections`, so other pages can read its
    /// summary and toc before it renders; `None` otherwise. Behind a pointer, so a page that never needs it costs
    /// one, and pages built from one file can share it.
    pub(crate) pre_block: Option<Arc<PreBlock>>,
    /// The shared modules the page's blocks and layout call by namespace.
    pub(crate) modules: ModuleSet,
    /// The `modules` value of the page's own front matter, if it has one, whose names were resolved against the
    /// site's modules. Kept so a later load can resolve them again before it takes the page.
    pub(crate) own_modules: Option<Box<serde_json::Value>>,
    /// The item the page was built from, when it is one of the pages a `generate` file makes; `None` for a file's own
    /// page and for its numbered pages, which [`Page::key`] tells apart by number.
    pub instance: Option<Arc<Instance>>,
    /// The file's `generate` table, when it is a pattern for pages rather than a page: it has an empty route and is
    /// never rendered, listed, linked to or counted itself.
    pub generator: Option<Arc<GenerateSpec>>,
    /// The file's `paginate` table, on its own page (page 1), which the numbered pages are made from at each load.
    pub(crate) paginate: Option<Arc<PaginateSpec>>,
    /// Where the page falls among the numbered pages of its file, when the file has a `paginate` table, even if its
    /// list fills one page; `None` otherwise.
    pub(crate) pager: Option<PagerRef>,
    /// What `page.terms` gives in each drafts mode, set after the pages are expanded, the same value on every page
    /// that carries no terms; `None` on a site that declares no taxonomy, where `page.terms` is `#{}`. Scripts get a
    /// copy of it, read-only as `page` is, never the value itself.
    pub(crate) terms: Option<Arc<crate::taxonomy::PageTerms>>,
}

/// A page's place among the numbered pages its file is split into.
#[derive(Debug, Clone)]
pub(crate) struct PagerRef {
    /// What all the file's pages share.
    pub set: Arc<crate::paginate::PagerSet>,
    /// 1 for the file's own page.
    pub number: NonZeroU32,
}

/// The item of data a page was built from, which tells it apart from the other pages built from its source.
#[derive(Debug)]
pub struct Instance {
    /// The item's slug, unique among the pages of one source.
    pub slug: Box<str>,
    /// What scripts see as `item`.
    pub item: InstanceItem,
    /// What scripts see as `item_key`: the map key, the array index, or the member's path under `content/`.
    pub key: rhai::Dynamic,
    /// What scripts see as `page.collection` in a build with drafts: the public name of the source's top-level
    /// folder's collection when that collection exists, else `""`. Shared by the pages of one source.
    pub collection: Arc<str>,
    /// The collection exists only through drafts, so a build without them has none and gives `""`.
    pub collection_drafts_only: bool,
}

impl Instance {
    /// What scripts see as `page.collection` in a build that includes drafts or not.
    pub fn collection(&self, drafts: bool) -> &str {
        if self.collection_drafts_only && !drafts {
            ""
        } else {
            &self.collection
        }
    }
}

/// The value a generated page's `item` comes from.
#[derive(Debug)]
pub enum InstanceItem {
    /// An item of a data value, as it is.
    Data(rhai::Dynamic),
    /// A collection's member, by source: its item is built with the collections at render, and taken from there.
    Member(PathBuf),
    /// A term of a declared taxonomy, by the taxonomy's name and the term's slug.
    Term { taxonomy: Box<str>, slug: Box<str> },
}

/// Which built page something belongs to: its source file and, for one of several pages built from that file, what
/// tells it apart from the others. A file's own page has no instance. Ordered by source first, so the pages of one
/// file sort together, after the file's own page, and a site whose pages all have none keeps the order of their
/// sources.
///
/// Maps keyed by it are looked up with a [`PageKeyRef`] through [`KeyView`], without building a key.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PageKey {
    pub source: PathBuf,
    pub instance: Option<InstanceId>,
}

/// What tells one of several pages built from a source apart from the others.
///
/// Ordered by slug, then number, so each item's pages sort together: an item's own page, its numbered pages from 2
/// in number order, then the next item. A numbered page of a file that isn't generated sorts as one with no slug, by
/// number, page 2 before page 10. A source's pages are either all items or all numbered, so how those two compare
/// never matters, but two instances compare equal only when they are equal, so the order agrees with `Eq` and `Hash`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum InstanceId {
    /// A page built from one item of data, by the item's slug.
    Item(Box<str>),
    /// A numbered page of a file split into several, from 2: page 1 is the file's own page.
    Page(NonZeroU32),
    /// A numbered page of a page built from one item, by the item's slug and the page's number, from 2: page 1 is
    /// the item's own page, an [`InstanceId::Item`].
    ItemPage(Box<str>, NonZeroU32),
}

/// An [`InstanceId`] borrowed from a page or a key. It compares and hashes as the owned form does, so maps keyed by
/// [`PageKey`] can be looked up with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InstanceRef<'a> {
    Item(&'a str),
    Page(NonZeroU32),
    ItemPage(&'a str, NonZeroU32),
}

impl InstanceId {
    pub fn borrowed(&self) -> InstanceRef<'_> {
        match self {
            Self::Item(slug) => InstanceRef::Item(slug),
            Self::Page(n) => InstanceRef::Page(*n),
            Self::ItemPage(slug, n) => InstanceRef::ItemPage(slug, *n),
        }
    }
}

impl<'a> InstanceRef<'a> {
    pub fn owned(self) -> InstanceId {
        match self {
            Self::Item(slug) => InstanceId::Item(slug.into()),
            Self::Page(n) => InstanceId::Page(n),
            Self::ItemPage(slug, n) => InstanceId::ItemPage(slug.into(), n),
        }
    }

    /// What the order compares, in turn: the slug (none for a numbered page of a file), the number (1 for an item's
    /// own page), and which variant it is, which tells apart values that agree on both.
    fn order(self) -> (&'a str, NonZeroU32, u8) {
        match self {
            Self::Item(slug) => (slug, NonZeroU32::MIN, 0),
            Self::ItemPage(slug, n) => (slug, n, 1),
            Self::Page(n) => ("", n, 2),
        }
    }
}

impl Ord for InstanceRef<'_> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.order().cmp(&other.order())
    }
}

impl PartialOrd for InstanceRef<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for InstanceId {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.borrowed().cmp(&other.borrowed())
    }
}

impl PartialOrd for InstanceId {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// A [`PageKey`] borrowed from a page or another key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct PageKeyRef<'a> {
    pub source: &'a Path,
    pub instance: Option<InstanceRef<'a>>,
}

/// Most pages are their file's only one, so a key without an instance hashes as its source alone, as a map keyed by
/// source did.
impl std::hash::Hash for PageKeyRef<'_> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.source.hash(state);
        if let Some(instance) = self.instance {
            instance.hash(state);
        }
    }
}

impl PageKey {
    /// The key of `source`'s own page.
    pub fn new(source: impl Into<PathBuf>) -> Self {
        Self {
            source: source.into(),
            instance: None,
        }
    }

    pub fn borrowed(&self) -> PageKeyRef<'_> {
        PageKeyRef {
            source: &self.source,
            instance: self.instance.as_ref().map(InstanceId::borrowed),
        }
    }
}

impl<'a> PageKeyRef<'a> {
    /// The key of `source`'s own page.
    pub fn of_file(source: &'a Path) -> Self {
        Self {
            source,
            instance: None,
        }
    }

    pub fn owned(self) -> PageKey {
        PageKey {
            source: self.source.to_path_buf(),
            instance: self.instance.map(InstanceRef::owned),
        }
    }

    /// The key as maps keyed by [`PageKey`] are looked up with.
    pub fn view(&self) -> &(dyn KeyView + 'a) {
        self
    }
}

/// What a [`PageKey`] and a [`PageKeyRef`] have in common, so that a map keyed by owned keys can be looked up with a
/// borrowed one: both hash and compare as the borrowed form.
pub trait KeyView {
    fn key(&self) -> PageKeyRef<'_>;
}

impl KeyView for PageKey {
    fn key(&self) -> PageKeyRef<'_> {
        self.borrowed()
    }
}

impl KeyView for PageKeyRef<'_> {
    fn key(&self) -> PageKeyRef<'_> {
        *self
    }
}

impl<'a> std::borrow::Borrow<dyn KeyView + 'a> for PageKey {
    fn borrow(&self) -> &(dyn KeyView + 'a) {
        self
    }
}

impl std::hash::Hash for dyn KeyView + '_ {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.key().hash(state);
    }
}

impl PartialEq for dyn KeyView + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Eq for dyn KeyView + '_ {}

impl PartialOrd for dyn KeyView + '_ {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for dyn KeyView + '_ {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.key().cmp(&other.key())
    }
}

impl std::hash::Hash for PageKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.borrowed().hash(state);
    }
}

impl PartialEq for PageKey {
    fn eq(&self, other: &Self) -> bool {
        self.borrowed() == other.borrowed()
    }
}

impl Eq for PageKey {}

impl PartialOrd for PageKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PageKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.borrowed().cmp(&other.borrowed())
    }
}

impl std::fmt::Display for PageKeyRef<'_> {
    /// The source, then the item: `content/team/member.md (item "alice")`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}{}", self.source.display(), Item(self.instance))
    }
}

/// A page's previous addresses, from its `aliases` and the `prev_address` in effect for it, or for a generated page
/// from each pattern of its file's `generate.prev_address`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageRedirects {
    /// The page's own `aliases`, as written, each checked.
    pub aliases: Box<[Box<str>]>,
    /// The addresses the previous address patterns give the page, in pattern order, leaving out any whose file is
    /// the page's own. A page's own `prev_address` gives at most one.
    pub prev: Box<[Box<str>]>,
    /// Why a pattern gave the page no address, such as a missing `date`, one per such pattern; empty when the page
    /// has `aliases`, which stand in for it.
    pub prev_unknown: Box<[Box<str>]>,
}

/// Pages of an earlier load that a new load may take in place of reading them again: each one's own files (its
/// source, its sidecar and every `_dir.toml` over it) are as they were. A page whose front matter binds modules is
/// taken only when its names resolve to the modules they did.
pub(crate) struct LoadReuse {
    /// [`crate::incremental::snapshot::config_print`] of the earlier load's config; the pages are taken only if
    /// the new config's is the same.
    pub config: u64,
    /// [`LoadOutcome::walk`] of the earlier load; the pages are taken only if `content/` holds the same files.
    pub walk: u64,
    /// [`LoadOutcome::static_walk`] of the earlier load; its `static/` templates are taken only if `static/` holds
    /// the same files.
    pub static_walk: u64,
    /// [`LoadOutcome::dir_sets`] of the earlier load; the pages are taken only if every `_dir.toml` binds the same
    /// modules, which can change without a `_dir.toml` changing when a module file comes or goes.
    pub dir_sets: HashMap<PathBuf, ModuleSet>,
    /// [`LoadOutcome::dir_scripts`] of the earlier load.
    pub dir_scripts: HashMap<PathBuf, Arc<[PathBuf]>>,
    /// By source.
    pub pages: HashMap<PathBuf, Page>,
}

/// What [`Site::load_reusing`] found besides the site.
#[derive(Debug, Default)]
pub(crate) struct LoadOutcome {
    /// A hash of every path the walk of `content/` found.
    pub walk: u64,
    /// A hash of every path the walk of `static/` found.
    pub static_walk: u64,
    /// The modules each `_dir.toml` that binds any binds, keyed by the file.
    pub dir_sets: HashMap<PathBuf, ModuleSet>,
    /// The folder scripts each `_dir.toml` names, keyed by the file, so a load whose lists resolve otherwise reads
    /// every page again.
    pub dir_scripts: HashMap<PathBuf, Arc<[PathBuf]>>,
    /// Pages taken from the [`LoadReuse`] rather than read again.
    pub reused: usize,
    /// Pages of the [`LoadReuse`] read again all the same, when it was taken from: each one's names now resolve to
    /// other modules, or it is under `static/` and that folder's files changed.
    pub refused: HashSet<PageKey>,
    /// Files read under `content/` and `static/`.
    #[cfg(test)]
    pub read: usize,
}

impl Page {
    /// The page's identity among the built pages: its item's slug, with its number when it isn't its item's first
    /// page, else its number when it isn't its file's first page, else nothing.
    pub fn key(&self) -> PageKeyRef<'_> {
        let instance = match (&self.instance, &self.pager) {
            (Some(i), Some(pager)) if pager.number.get() > 1 => {
                Some(InstanceRef::ItemPage(&i.slug, pager.number))
            }
            (Some(i), _) => Some(InstanceRef::Item(&i.slug)),
            (None, Some(pager)) if pager.number.get() > 1 => Some(InstanceRef::Page(pager.number)),
            (None, _) => None,
        };
        PageKeyRef {
            source: &self.source,
            instance,
        }
    }

    /// Built from its file rather than being the file's own page: a page of an item, or a numbered page after the
    /// first. These are the pages a later load makes again rather than reusing, and that join no collection.
    pub fn is_derived(&self) -> bool {
        self.key().instance.is_some()
    }

    /// The table of contents before blocks run and the summary: the ones parsed at load, or else parsed now.
    pub(crate) fn pre_block(&self, math: bool) -> Cow<'_, PreBlock> {
        match &self.pre_block {
            Some(kept) => Cow::Borrowed(kept),
            None => Cow::Owned(page::pre_block(self, math)),
        }
    }

    /// Byte ranges of the body inside code, where `{{` stays literal: the ones found at load, or else found now.
    pub(crate) fn code_ranges(&self, math: bool) -> Cow<'_, [Range<usize>]> {
        match &self.pre_block {
            Some(kept) => Cow::Borrowed(&kept.code_ranges),
            None => Cow::Owned(page::code_ranges(&self.body, math)),
        }
    }

    /// The URL 0.6 gave a page that its date prefix moved, if [`Page::dated`].
    pub fn dated_url(&self) -> Option<String> {
        self.dated.then(|| route_for_page(&self.rel, true).url)
    }
}

#[derive(Debug)]
pub struct Site {
    pub root: PathBuf,
    pub pages: Vec<Page>,
    /// Paths relative to `static/`.
    pub static_files: Vec<PathBuf>,
    /// Non-page files in `content/`, relative to it, with whether a drafted folder hides them.
    pub content_assets: Vec<(PathBuf, bool)>,
    /// Paths relative to the theme's `static/`, including ones the site overrides.
    pub theme_static_files: Vec<PathBuf>,
    pub config: Config,
    pub engine: Arc<ScriptEngine>,
    pub data: SiteData,
    /// Per-file problems found while loading. The site holds everything that did load; any entry fails the build.
    pub load_errors: Vec<Error>,
    /// Folders (relative to `content/`) whose `_dir.toml` failed to load. Their pages stay in the site, but their
    /// render errors are dropped because the `_dir.toml` error already explains them.
    broken_dirs: BTreeSet<PathBuf>,
    /// Folder scripts that don't parse, each already reported.
    pub(crate) failed_scripts: BTreeSet<PathBuf>,
    /// The folder scripts each `_dir.toml` names, keyed by the file, for the lists that resolved.
    pub(crate) dir_scripts: HashMap<PathBuf, Arc<[PathBuf]>>,
    /// Every `_dir.toml` with a `scripts` list and the files its good entries lead to, bad lists included.
    pub(crate) script_names: ScriptNames,
    /// Markdown files under `content/` (relative to it) that failed to load, each with whether its front matter has a
    /// `generate` table. Links to the others resolve, so the file's own error isn't repeated on every page that links
    /// to it; a generator has no address of its own to resolve to.
    failed_markdown: Vec<(PathBuf, bool)>,
    /// Which collections' and taxonomies' items a render can read, whose pages' summaries and tocs were parsed at
    /// load. See [`scripts_name`].
    pub(crate) items_read: collections::ItemsRead,
    /// The `site` scope variable, built once from the config.
    pub(crate) site_map: rhai::Map,
    /// Every collection, resolved from `[collections]` and the top-level folders of `content/`.
    pub collections: Arc<collections::Defs>,
    /// Each declared taxonomy's terms, gathered from the pages as loaded.
    pub(crate) taxonomies: crate::taxonomy::Taxonomies,
}

#[derive(Debug, Clone, Default)]
pub struct LoadOptions {
    /// Each `reuben.<env>.toml` to merge over the base config, in order; each must exist.
    pub envs: Vec<String>,
    /// The load is `reuben check`'s, which turns the script rules, [`crate::config::LINT_RULES`], on unless the site
    /// disables them. Otherwise each is on only when the site lists it in `a11y.enable`.
    pub lint: bool,
}

pub struct BuildOptions {
    pub drafts: bool,
    pub out: PathBuf,
    /// Worker threads for rendering; `None` lets the renderer choose.
    pub jobs: Option<usize>,
}

/// What `Site::render` returns: the built site and its report, or why it failed.
pub type RenderResult = Result<(Output, BuildReport), Failure>;

pub struct RenderOptions {
    pub drafts: bool,
    /// Worker threads for rendering; `None` lets the renderer choose.
    pub jobs: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildReport {
    pub pages_written: usize,
    pub static_copied: usize,
    pub drafts_skipped: usize,
    pub warnings: Vec<String>,
    /// Findings of the accessibility and script rules, sorted. They never fail a build.
    pub findings: Vec<Finding>,
}

/// A failed render or build: every error found, plus the accessibility findings of the pages that did render and
/// the script findings of the site's code, and the plain warnings. Derefs to the errors, since they are what made it
/// fail.
#[derive(Debug)]
pub struct Failure {
    pub errors: Vec<Error>,
    pub findings: Vec<Finding>,
    pub warnings: Vec<String>,
}

impl std::ops::Deref for Failure {
    type Target = Vec<Error>;

    fn deref(&self) -> &Vec<Error> {
        &self.errors
    }
}

impl From<Vec<Error>> for Failure {
    fn from(errors: Vec<Error>) -> Self {
        Self {
            errors,
            findings: Vec::new(),
            warnings: Vec::new(),
        }
    }
}

/// A page's rendered text and what the checks found in it, all shared, so a session reusing the result copies
/// nothing.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Rendered {
    /// Kept out of the cache's JSON: the cache file holds every page's HTML in a section of its own.
    #[serde(skip)]
    pub(crate) html: Arc<str>,
    /// Sorted, repeats kept.
    findings: Arc<Vec<Finding>>,
    /// Local links of the page, to be checked once every output file is known.
    #[serde(with = "crate::incremental::cache::local_links")]
    links: Arc<Vec<LocalLink>>,
    /// Every id in the page, for the anchors other pages link to. `None` when the HTML pass was skipped: the ids are
    /// then collected only if a link asks for one of them.
    ids: Option<Arc<HashSet<String>>>,
    /// The `#anchor`s this page's source links ask for, to be checked against their target's ids.
    anchors: Arc<Vec<AnchorRequest>>,
}

/// Gives a render earlier results for pages whose inputs haven't changed.
pub(crate) trait Reuse: Sync {
    /// The stored result of `page`, if it can stand for a fresh render. `assets` is the map the page would render
    /// with, `ids_now` whether its ids would be collected now because another file may replace its output,
    /// and `pager` works out the hash of the `pager` the page would see, if it is one of a paginated file's pages.
    fn reuse(
        &self,
        page: &Page,
        assets: &AssetMap,
        ids_now: bool,
        pager: &dyn Fn() -> Option<PagerHash>,
    ) -> Option<Rendered>;
}

/// One page a render rendered rather than reused.
#[derive(Debug)]
pub(crate) struct Done {
    pub key: PageKey,
    /// The result when the page rendered, `None` when it failed.
    pub result: Option<Rendered>,
    pub deps: crate::incremental::record::Deps,
    pub ids_now: bool,
    /// The hash of the HTML when the page was written to the stage, and `result`'s text left empty.
    pub staged: Option<u64>,
    /// For one of a paginated file's pages, the hash of the `pager` it saw.
    pub pager: Option<PagerHash>,
}

/// A render that reuses what it can, and collects what it rendered.
struct Session<'r> {
    reuse: &'r dyn Reuse,
    done: Mutex<Vec<Done>>,
    /// What the last render's `link-target` check was worked out against going in, and this render's coming out.
    links: Mutex<Option<LinkCache>>,
    /// The last render's page findings, handed back by the caller, for this render to splice its changes into.
    findings: Mutex<Option<Vec<Finding>>>,
    /// The last render's output going in, and this render's coming out.
    output: Mutex<Option<KeptOutput>>,
    /// The git state the sitemap's dates come from, kept between rebuilds.
    git: &'r lastmod::GitCache,
    /// The site's page index for the render's `drafts`, when the caller has already worked it out.
    index: Option<Arc<PageIndex>>,
    /// The last render's collections going in, and this render's coming out.
    collections: Mutex<Option<collections::Built>>,
}

/// What a render that ran the `link-target` check for unbuilt files (one with no errors) worked its pages' findings
/// out against: the output keys and base path, and the pages.
///
/// A reused page keeps its own findings and links, so while the keys and the base path stay the same, so does its
/// part of the list: only pages that rendered, and pages with anchors (whose targets may have changed), are worked
/// out again and spliced in. The list itself is the report's, which the caller hands back (see
/// [`crate::incremental::Incremental::recycle`]), so no second copy is kept.
#[derive(Debug, Default)]
pub(crate) struct LinkCache {
    keys: Vec<PathBuf>,
    base: String,
    /// The key of every page the render merged, in key order.
    pages: Vec<PageKey>,
    /// Each redirect's file and the URL of the page it redirects to, sorted by file, which a link to the file names.
    redirects: Vec<(PathBuf, Box<str>)>,
    /// How many findings those pages had, `link-target` and anchor ones included, without the script findings. They
    /// are sorted and without repeats, so one run per page, in `pages` order, since findings sort by page first;
    /// a list handed back to splice into must be that list, so it must have this many.
    pub(crate) len: usize,
    /// How many pages the render that left this cache checked, for tests.
    #[cfg(test)]
    pub(crate) checked: usize,
    /// How many pages' runs that render worked out, for tests.
    #[cfg(test)]
    pub(crate) worked: usize,
}

/// What a render takes from earlier ones, for [`Site::render_reusing_on`].
pub(crate) struct Reusing<'a> {
    /// Each page's earlier result, when it has one.
    pub(crate) reuse: &'a dyn Reuse,
    /// Earlier scans of the site's code that hasn't changed.
    pub(crate) scans: &'a ScanCache,
    /// What the last render kept, whose findings and output entries stand for the pages `reuse` gave.
    pub(crate) kept: Kept,
    /// The page findings of the render that left `kept.links`, which the render splices its changes into; without
    /// them, it works out every page's findings.
    pub(crate) findings: Option<Vec<Finding>>,
    /// The git state the sitemap's dates come from, read again only when it may have changed.
    pub(crate) git: &'a lastmod::GitCache,
    /// The site's page index, if given; it must be `Site::page_index(opts.drafts)`.
    pub(crate) index: Option<Arc<PageIndex>>,
}

/// What a session keeps of one render for the next.
#[derive(Debug, Default)]
pub(crate) struct Kept {
    pub(crate) links: Option<LinkCache>,
    pub(crate) output: Option<KeptOutput>,
    pub(crate) collections: Option<collections::Built>,
}

/// The output of a render with no errors that wrote nothing to a stage. The next render starts from it while the
/// same pages are in the build, so a reused page's entry, which holds the same shared bytes, stays where it is.
#[derive(Debug)]
pub(crate) struct KeptOutput {
    output: Output,
    /// The key and output path of every page whose entry is keyed by its output path (every page in the build but
    /// stylesheets), in the site's order. A page whose address changed has a new output path, and the entry at its
    /// previous one must not stay.
    pages: Vec<(PageKey, PathBuf)>,
    /// Every other key: copied files, stylesheets, the sitemap, `_headers`, `_redirects` and redirect pages, which a
    /// render works out afresh.
    extras: Vec<PathBuf>,
    /// How many pages' entries the render that kept this wrote, for tests.
    #[cfg(test)]
    pub(crate) written: usize,
}

/// A page with its position in `Site::pages`.
type Positioned<'a> = (usize, &'a Page);

/// One page a render merged: what it found, and what it links to, for the checks that need every page.
struct Entry<'a> {
    page: &'a Page,
    /// The page's position in `Site::pages`.
    index: usize,
    /// The page's own findings and local links, `None` when it failed.
    findings: Option<Arc<Vec<Finding>>>,
    links: Option<Arc<Vec<LocalLink>>>,
    anchors: Arc<Vec<AnchorRequest>>,
}

/// More pages to splice in than this, and a render assembles the list afresh instead.
const SPLICE_LIMIT: usize = 64;

impl Rendered {
    fn unchecked() -> Self {
        Self {
            html: Arc::default(),
            findings: Arc::default(),
            links: Arc::default(),
            ids: None,
            anchors: Arc::default(),
        }
    }
}

/// What a build has gathered so far, added to in page order so nothing depends on which thread finished first.
struct Merged<'a> {
    output: Output,
    errors: Vec<Error>,
    /// Each stylesheet to process, and whether it gets a hashed name.
    css_jobs: Vec<(CssJob, bool)>,
    templates: CssTemplates,
    partial_pages: usize,
    /// Every page but the stylesheets that rendered, in merge order.
    entries: Vec<Entry<'a>>,
    /// Only Markdown pages are anchor targets. A list, made a map only if some link has a fragment, as most renders
    /// look nothing up in it.
    page_ids: Vec<(PageKeyRef<'a>, Arc<HashSet<String>>)>,
    /// Markdown pages whose ids weren't collected as they rendered.
    unscanned: Vec<(PageKeyRef<'a>, &'a Page)>,
    /// HTML pages were written to staging as they rendered.
    staged: bool,
    /// `output` started as the last render's, where every reused page's entry already is.
    kept: bool,
    /// The keys of `output` that no page's output path gave.
    extras: Vec<PathBuf>,
    /// Pages whose entries were written into `output`.
    #[cfg(test)]
    written: usize,
    /// The `keep` globs when hashing is on.
    keep: Option<Vec<glob::Pattern>>,
}

impl<'a> Merged<'a> {
    fn new(
        site: &Site,
        errors: Vec<Error>,
        drafts: &[&Page],
        staged: bool,
        kept: Option<Output>,
    ) -> Self {
        Self {
            kept: kept.is_some(),
            output: kept.unwrap_or_default(),
            extras: Vec::new(),
            #[cfg(test)]
            written: 0,
            errors,
            css_jobs: Vec::new(),
            // CSS templates are imported as their rendered text. One that failed to load or render is imported as
            // empty, since its own error is already reported and importers would only add noise.
            templates: CssTemplates {
                rendered: site
                    .load_errors
                    .iter()
                    .filter(|e| is_css(&e.path))
                    .map(|e| (css::normalize(&e.path), String::new()))
                    .collect(),
                unrendered: drafts
                    .iter()
                    .filter(|p| is_css(&p.route.file))
                    .map(|p| css::normalize(&p.source))
                    .collect(),
                ignore: Some((css::normalize(&site.root), site.config.ignore.clone())),
            },
            partial_pages: 0,
            entries: Vec::new(),
            page_ids: Vec::new(),
            unscanned: Vec::new(),
            staged,
            keep: site
                .config
                .assets
                .hash
                .then(|| site.config.assets.keep_patterns()),
        }
    }

    /// Whether the output at `rel` gets a hashed name.
    fn hashable(&self, rel: &Path) -> bool {
        self.keep
            .as_ref()
            .is_some_and(|keep| assets::is_hashable(rel, keep))
    }

    /// Adds an output file that isn't a page's.
    fn add_extra(&mut self, key: PathBuf, file: OutputFile) {
        self.extras.push(key.clone());
        self.output.files.insert(key, file);
    }
}

impl Site {
    pub fn load(root: &Path) -> Result<Site, Vec<Error>> {
        Self::load_with(root, &LoadOptions::default())
    }

    /// Reads every page and static file. Only a broken config (`reuben.toml` and its `include` files) stops the
    /// load; a bad page, data file, `_dir.toml` or module is kept in `load_errors` and the rest still loads.
    pub fn load_with(root: &Path, opts: &LoadOptions) -> Result<Site, Vec<Error>> {
        Self::load_inner(root, opts, None, false).map(|(site, _)| site)
    }

    /// [`Site::load_with`], taking the pages of `reuse` in place of reading them again when its config and its walk
    /// of `content/` are the new load's. Every other step runs as a fresh load runs it: draft marking, module
    /// compiling, the scan for `collections` and the summaries it needs work out the same from the same pages.
    pub(crate) fn load_reusing(
        root: &Path,
        opts: &LoadOptions,
        reuse: Option<LoadReuse>,
    ) -> Result<(Site, LoadOutcome), Vec<Error>> {
        Self::load_inner(root, opts, reuse, true)
    }

    fn load_inner(
        root: &Path,
        opts: &LoadOptions,
        reuse: Option<LoadReuse>,
        hash_walk: bool,
    ) -> Result<(Site, LoadOutcome), Vec<Error>> {
        let mut errors = Vec::new();
        let mut pages = Vec::new();
        let mut outcome = LoadOutcome::default();

        let config = config::load_with(root, &opts.envs, opts.lint)?;
        let mut engine = ScriptEngine::new(root);
        engine.set_base_url(&config.base_url);
        engine.set_markdown(&config.markdown);
        let module_errors = engine
            .load_modules(&Roots {
                site: root.to_path_buf(),
                theme: config.theme.clone(),
                ignore: config.ignore.clone(),
            })
            .err()
            .unwrap_or_default();
        let module_error_paths: HashSet<PathBuf> =
            module_errors.iter().map(|e| e.path.clone()).collect();
        errors.extend(module_errors);
        engine.module_registry().seal_load_failures();
        let site_scope = page::site_map(&config).map_err(|e| vec![e])?;

        // A data script's includes see `site` but not `data`, which they are still building.
        engine.set_site_scope(site_scope.clone(), rhai::Map::new());
        let (site_data, mut data_errors) = data::load(root, &engine, &site_scope, &config.ignore);
        errors.append(&mut data_errors);
        engine.set_site_scope(site_scope.clone(), site_data.value.clone());

        let content = root.join("content");
        let mut walk_errors = Vec::new();
        let (walked, listing) = walk(&content, root, &config.ignore, &mut walk_errors);
        if hash_walk {
            outcome.walk = walk_print(&walked);
        }
        let (collection_defs, mut def_errors) =
            collections::Defs::resolve(root, &config, &listing.dirs);
        errors.append(&mut def_errors);
        let (dirs, mut dir_errors) =
            dirs::from_files(&content, walked.iter().map(|(path, _)| path.as_path()));
        errors.append(&mut dir_errors);
        errors.append(&mut walk_errors);
        let mut broken_dirs = dirs.broken().clone();
        let registry = engine.module_registry();
        let scripts_in = ScriptsIn {
            root,
            content: &content,
            listing: &listing,
            ignore: &config.ignore,
            engine: &engine,
        };
        let mut folders =
            Folders::content(&dirs, registry, &scripts_in, &mut errors, &mut broken_dirs);
        if hash_walk {
            outcome.dir_sets = folders.dir_sets.clone();
            outcome.dir_scripts = folders.dir_scripts.clone();
        }
        let (mut reusable, static_walk) = reuse
            .filter(|r| {
                r.walk == outcome.walk
                    && r.dir_sets == folders.dir_sets
                    && r.dir_scripts == folders.dir_scripts
                    && r.config == crate::incremental::snapshot::config_print(&config)
            })
            .map_or_else(
                || (HashMap::new(), None),
                |r| (r.pages, Some(r.static_walk)),
            );
        let mut asset_rels = Vec::new();
        let mut failed_markdown = Vec::new();
        let mut failed_fields = Vec::new();
        let mut term_fields = Vec::new();
        let to_load: Vec<(PathBuf, PathBuf)> = walked
            .into_iter()
            .filter(|(_, rel)| content_walk_loads(rel))
            .collect();
        let taken: Vec<Option<Page>> = if reusable.is_empty() {
            Vec::new()
        } else {
            to_load
                .iter()
                .map(|(path, rel)| {
                    let page = reusable.remove(path)?;
                    if page.rel == *rel && folders.binds_as_before(&page) {
                        Some(page)
                    } else {
                        outcome.refused.insert(page.key().owned());
                        None
                    }
                })
                .collect()
        };
        outcome.reused = taken.iter().flatten().count();
        #[cfg(test)]
        {
            outcome.read = to_load.len() - outcome.reused;
        }
        let routing = Routing::of(&config);
        let load_one = |path: &PathBuf, rel: &PathBuf| {
            #[cfg(test)]
            record_work_thread(path);
            if path.extension().is_some_and(|e| e == "md") {
                let kind = PageKind::Markdown;
                load_page(path, rel, &folders, &listing, kind, config.a11y, routing).map(Some)
            } else {
                load_template(path, rel, &folders, &listing, config.a11y, routing)
            }
        };
        // Loaded in parallel; zipping the results back with the walk list keeps walk order.
        let loaded_all: Vec<_> = if taken.is_empty() {
            to_load
                .par_iter()
                .map(|(path, rel)| load_one(path, rel))
                .collect()
        } else {
            to_load
                .par_iter()
                .zip(taken)
                .map(|((path, rel), page)| match page {
                    Some(page) => Ok(Some(page)),
                    None => load_one(path, rel),
                })
                .collect()
        };
        // Sized up front: growing the list would copy every page moved into it so far, each time it grows. Rounded up
        // to the power of two that growing would have reached: glibc places a block by size, and an exact one, a few
        // megabytes on a large site, left `serve` holding about 20 MB more after four edits.
        let loaded_pages = loaded_all
            .iter()
            .filter(|l| matches!(l, Ok(Some(_))))
            .count();
        pages.reserve(loaded_pages.next_power_of_two());
        for ((path, rel), loaded) in to_load.into_iter().zip(loaded_all) {
            let is_markdown = path.extension().is_some_and(|e| e == "md");
            match loaded {
                Ok(Some(page)) => pages.push(page),
                Ok(None) => asset_rels.push(rel),
                Err(f) => {
                    if is_markdown {
                        failed_markdown.push((rel.clone(), f.generator));
                    }
                    failed_fields.extend(f.fields);
                    term_fields.extend(f.term_field);
                    errors.extend(f.errors);
                    // The broken `_dir.toml` is already reported, and without its defaults a page would only add
                    // misleading errors (a missing title, say). Problems in the file itself are its own.
                    if !dirs.folder_broken(rel.parent().unwrap_or(Path::new(""))) {
                        errors.extend(f.from_defaults);
                    }
                }
            }
        }
        sidecar_scripts(
            &pages,
            &folders.script_names,
            &content,
            &mut errors,
            &mut broken_dirs,
        );
        mark_draft_excluded(&mut pages, &dirs);
        collection_defs.assign(&mut pages, &config, &|rel| dirs.folder_broken(rel));
        let content_assets = asset_rels
            .into_iter()
            .map(|rel| {
                let hidden = asset_drafted(&rel, &pages, &dirs);
                (rel, hidden)
            })
            .collect();

        let static_dir = root.join("static");
        let mut static_files = Vec::new();
        if static_dir.exists() {
            let (walked, listing) = walk(&static_dir, root, &config.ignore, &mut errors);
            if hash_walk {
                outcome.static_walk = walk_print(&walked);
            }
            let to_load: Vec<(PathBuf, PathBuf)> = walked
                .into_iter()
                .filter(|(_, rel)| !is_junk(rel))
                .collect();
            let folders = Folders::static_dir(registry);
            // A template's sidecar is found in the walk, so the same walk finds the same one.
            let same_walk = static_walk == Some(outcome.static_walk);
            let taken: Vec<Option<Page>> = to_load
                .iter()
                .map(|(path, rel)| {
                    let page = reusable.remove(path)?;
                    if same_walk
                        && page.from_static
                        && page.rel == *rel
                        && folders.binds_as_before(&page)
                    {
                        Some(page)
                    } else {
                        outcome.refused.insert(page.key().owned());
                        None
                    }
                })
                .collect();
            let reused = taken.iter().flatten().count();
            outcome.reused += reused;
            #[cfg(test)]
            {
                outcome.read += to_load.len() - reused;
            }
            let loaded_all: Vec<_> = to_load
                .par_iter()
                .zip(taken)
                .map(|((path, rel), page)| match page {
                    Some(page) => Ok(Some(page)),
                    None => load_template(path, rel, &folders, &listing, config.a11y, routing),
                })
                .collect();
            for ((_, rel), loaded) in to_load.into_iter().zip(loaded_all) {
                match loaded {
                    Ok(Some(mut page)) => {
                        page.draft_excluded = page.front_matter.draft;
                        pages.push(page);
                    }
                    Ok(None) => static_files.push(rel),
                    Err(f) => {
                        failed_fields.extend(f.fields);
                        term_fields.extend(f.term_field);
                        errors.extend(f.errors);
                    }
                }
            }
        }

        // Pages the walks no longer reach, if any, go with the rest of the earlier load.
        drop(reusable);
        let failed_scripts = std::mem::take(&mut folders.failed_scripts);
        let dir_scripts = folders.dir_scripts.clone();
        let script_names = std::mem::take(&mut folders.script_names);

        let theme_static_files = match config.theme.as_ref() {
            Some(theme) if theme.join("static").exists() => {
                walk(&theme.join("static"), root, &config.ignore, &mut errors)
                    .0
                    .into_iter()
                    .map(|(_, rel)| rel)
                    .filter(|rel| !is_junk(rel))
                    .collect()
            }
            _ => Vec::new(),
        };

        errors.extend(folders.compile(&pages, &engine, &module_error_paths));
        // Every module a page binds has now been compiled, so the ones that failed are known and reported.
        registry.seal_load_failures();

        // Gathered from the pages as loaded, before any `generate` or `paginate` file makes pages, which carry none.
        let mut taxonomies = crate::taxonomy::Taxonomies::default();
        if !config.taxonomies.is_empty() {
            // Every `_dir.toml`'s own fields are checked on it, as one that failed to load gives no page its fields
            // and one may have no page under it; each problem is still reported once, however many pages inherit it.
            let loaded = dirs.files().map(|(_, value, file)| (file, value));
            for (file, value) in loaded.chain(dirs.unloaded()) {
                failed_fields.extend(config.taxonomies.keys().filter_map(|name| {
                    Some(crate::taxonomy::FailedField {
                        name: name.clone(),
                        value: value.get(name)?.clone(),
                        set_by: file.to_path_buf(),
                        page: false,
                    })
                }));
            }
            let (gathered, mut taxonomy_errors) =
                crate::taxonomy::gather(root, &pages, &failed_fields, &config);
            taxonomies = gathered;
            errors.append(&mut taxonomy_errors);
        }
        for field in term_fields {
            errors.extend(field.errors(&taxonomies));
        }

        // Collection items carry each member's summary and toc before blocks run, which takes a parse of its own.
        // Only a script that names `collections` can read them, so without one the items go without and each page
        // is parsed only when it renders.
        // A generator over a collection gives each page its member's item, and a paginated file over one gives each
        // page its members' items, which are built at render, so their members are parsed too, and only they when no
        // script names `collections`.
        // A term lists its pages as a collection does, so a script that names `taxonomies` reads their items too; a
        // site that declares no taxonomy is not scanned for the name.
        let [collections_named, taxonomies_named] = if config.taxonomies.is_empty() {
            let [named] = scripts_name(root, &config, &pages, &engine, ["collections"]);
            [named, false]
        } else {
            scripts_name(
                root,
                &config,
                &pages,
                &engine,
                ["collections", "taxonomies"],
            )
        };
        let items_read = collections::ItemsRead::of_sources(
            collections_named,
            taxonomies_named,
            &pages,
            &collection_defs,
            &config,
        );
        // Pages have their terms only once the pages `generate` files make have their URLs, so which carry a read
        // taxonomy's terms comes from the gathering.
        let carried = taxonomies.carried_at_load(&items_read.taxonomies, pages.len());
        // A reused page keeps the summary it was given, worked out from the same body under the same config, and
        // loses one that this load wouldn't give it.
        if items_read.any() || outcome.reused > 0 {
            let math = config.markdown.math;
            pages.par_iter_mut().enumerate().for_each(|(i, p)| {
                if !(items_read.reads(p) || carried.get(i).copied().unwrap_or(false)) {
                    p.pre_block = None;
                } else if p.pre_block.is_none() {
                    p.pre_block = Some(Arc::new(page::pre_block(p, math)));
                }
            });
        }
        // After the scans above, which the pages made here would only repeat, as they share their file's text.
        if pages
            .iter()
            .any(|p| p.generator.is_some() || p.paginate.is_some())
        {
            pages = crate::generate::expand_all(
                pages,
                &site_data,
                &collection_defs,
                &config,
                &taxonomies,
                &mut errors,
            );
            taxonomies.reindex(&pages);
            errors.extend(taxonomies.link(root, &pages));
        }
        // Every page, the ones just made included, has every declared taxonomy in `page.terms`; a site with none
        // gives each page `#{}` without keeping anything per page.
        if !config.taxonomies.is_empty() {
            taxonomies.give_terms(&mut pages);
        }

        let site = Site {
            data: site_data,
            root: root.to_path_buf(),
            pages,
            static_files,
            content_assets,
            theme_static_files,
            config,
            engine: Arc::new(engine),
            load_errors: errors,
            broken_dirs,
            failed_scripts,
            dir_scripts,
            script_names,
            failed_markdown,
            site_map: site_scope,
            items_read,
            collections: Arc::new(collection_defs),
            taxonomies,
        };
        Ok((site, outcome))
    }

    /// Every Markdown page a link can name, drafts included but marked as excluded unless `drafts` is set.
    pub(crate) fn page_index(&self, drafts: bool) -> PageIndex {
        let content = self.root.join("content");
        let markdown = |p: &&Page| p.kind == PageKind::Markdown && !p.from_static;
        let linkable = |p: &&Page| markdown(p) && p.generator.is_none();
        let excluded = |p: &Page| p.draft_excluded && !drafts;
        let target = |p: &Page| Target {
            url: p.route.url.clone(),
            excluded_draft: excluded(p),
        };
        debug_assert!(
            self.pages
                .iter()
                .filter(markdown)
                .all(|p| content.join(&p.rel) == p.source),
            "a content page's source is its path under content/"
        );
        let generated: Vec<(PageKey, Target)> = self
            .pages
            .iter()
            .filter(linkable)
            .filter(|p| p.is_derived())
            .map(|p| (p.key().owned(), target(p)))
            .collect();
        let loaded = self
            .pages
            .iter()
            .filter(linkable)
            .filter(|p| !p.is_derived())
            .map(|p| (p.rel.clone(), target(p)));
        debug_assert!(
            self.pages.windows(2).all(|w| !w[1].is_derived()
                || (w[0].source == w[1].source
                    && (w[0].generator.is_some() || w[0].pager.is_some() || w[0].is_derived()))),
            "a generator's pages follow it, and a file's numbered pages follow its first"
        );
        // Written as a link to it would be, so the advice can be followed as given.
        let base = check::base_path(&self.config.base_url);
        let base = base.trim_end_matches('/');
        // A generator's pages follow it in `self.pages`, in slug order, so its first built one is the example.
        let generators = self
            .pages
            .iter()
            .enumerate()
            .filter(|(_, p)| markdown(p) && p.generator.is_some())
            .map(|(at, p)| {
                let example = self.pages[at + 1..]
                    .iter()
                    .take_while(|made| made.source == p.source && made.is_derived())
                    .find(|made| !excluded(made))
                    .map(|made| format!("{base}{}", made.route.url));
                let excluded_draft = excluded(p);
                (
                    p.rel.clone(),
                    Generator {
                        example,
                        excluded_draft,
                    },
                )
            });
        let failed_generators = self
            .failed_markdown
            .iter()
            .filter(|(_, generator)| *generator)
            .map(|(rel, _)| {
                let none = Generator {
                    example: None,
                    excluded_draft: false,
                };
                (rel.clone(), none)
            });
        let failed = self
            .failed_markdown
            .iter()
            .filter(|(_, generator)| !generator)
            .map(|(rel, _)| {
                (
                    rel.clone(),
                    Target {
                        url: default_route(rel, self.config.trailing_slash).url,
                        excluded_draft: false,
                    },
                )
            });
        PageIndex::new(&content, loaded.chain(failed))
            .with_generated(generated)
            .with_generators(generators.chain(failed_generators))
    }

    /// A page's table of contents before blocks run and its summary, as other pages read them from its collection
    /// item: the ones parsed at load when a script may read `collections`, or else parsed now.
    pub fn pre_block<'a>(&self, page: &'a Page) -> Cow<'a, PreBlock> {
        page.pre_block(self.config.markdown.math)
    }

    /// Renders the whole site into memory. Nothing touches the disk, and no file is `OutputFile::Staged`.
    pub fn render(&self, opts: &RenderOptions) -> Result<(Output, BuildReport), Failure> {
        let pool = Pool::new(opts.jobs);
        pool.install(|| self.render_into(opts, None, &pool, Teardown::Drop, None, None))
    }

    /// [`Site::render`], taking each page's result from `reuse` when it has one. Every other page renders while
    /// recording what it resolved, and comes back in the list, in no particular order. Everything that looks across
    /// pages (collisions, collections, stylesheets, hashing, the sitemap, anchors and `link-target`) is worked out
    /// afresh from the merged results, as a clean render does.
    #[cfg(test)]
    pub(crate) fn render_reusing(
        &self,
        opts: &RenderOptions,
        reuse: &dyn Reuse,
    ) -> (RenderResult, Vec<Done>) {
        let (result, done, _) = self.render_reusing_on(
            opts,
            &Pool::new(opts.jobs),
            None,
            Teardown::Drop,
            Reusing {
                reuse,
                scans: &ScanCache::new(),
                kept: Kept::default(),
                findings: None,
                git: &lastmod::GitCache::default(),
                index: None,
            },
        );
        (result, done)
    }

    /// [`Site::render_reusing`] on `pool`, which the caller made for `opts.jobs`, reusing what `reusing` carries from
    /// earlier renders (see [`Reusing`]). With a `stage`, every page but CSS is written there as `Site::build`
    /// writes it, and each rendered one's `Done` carries the hash of its HTML in place of the text. The render's
    /// working state goes as `teardown` says. What this render keeps comes back.
    pub(crate) fn render_reusing_on(
        &self,
        opts: &RenderOptions,
        pool: &Pool,
        stage: Option<&Path>,
        teardown: Teardown,
        reusing: Reusing<'_>,
    ) -> (RenderResult, Vec<Done>, Kept) {
        let Reusing {
            reuse,
            scans,
            kept,
            findings,
            git,
            index,
        } = reusing;
        let session = Session {
            reuse,
            done: Mutex::new(Vec::new()),
            links: Mutex::new(kept.links),
            findings: Mutex::new(findings),
            output: Mutex::new(kept.output),
            git,
            index,
            collections: Mutex::new(kept.collections),
        };
        let result = pool
            .install(|| self.render_into(opts, stage, pool, teardown, Some(&session), Some(scans)));
        let done = session
            .done
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let kept = Kept {
            links: session
                .links
                .into_inner()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            output: session
                .output
                .into_inner()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            collections: session
                .collections
                .into_inner()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        };
        (result, done, kept)
    }

    /// Loads the site at `root` and renders it into memory, both on one pool of `opts.jobs` threads. The site comes
    /// back with the render's result, so its config can be read even when the render fails.
    pub fn load_and_render(
        root: &Path,
        load: &LoadOptions,
        opts: &RenderOptions,
    ) -> Result<(Site, RenderResult), Vec<Error>> {
        let pool = Pool::new(opts.jobs);
        pool.install(|| {
            let site = Site::load_with(root, load).map_err(|errors| pool.with_error(errors))?;
            let rendered = site.render_into(opts, None, &pool, Teardown::Drop, None, None);
            Ok((site, rendered))
        })
    }

    /// Loads the site at `root` and builds it into `opts.out`, all on one pool of `opts.jobs` threads, like
    /// `Site::load_with` and then `Site::build`.
    pub fn load_and_build(
        root: &Path,
        load: &LoadOptions,
        opts: &BuildOptions,
    ) -> Result<BuildReport, Failure> {
        Self::load_and_build_then(root, load, opts, Teardown::Drop)
    }

    /// [`Site::load_and_build`] for a process that exits as soon as this returns, such as the `reuben build`
    /// command. The site and the build's working state are left for the operating system to reclaim at exit instead
    /// of being freed one allocation at a time, which takes several milliseconds on a large site. A process that
    /// goes on running never gets that memory back, so it should call [`Site::load_and_build`].
    pub fn load_and_build_for_exit(
        root: &Path,
        load: &LoadOptions,
        opts: &BuildOptions,
    ) -> Result<BuildReport, Failure> {
        Self::load_and_build_then(root, load, opts, Teardown::Leave)
    }

    fn load_and_build_then(
        root: &Path,
        load: &LoadOptions,
        opts: &BuildOptions,
        teardown: Teardown,
    ) -> Result<BuildReport, Failure> {
        let pool = Pool::new(opts.jobs);
        pool.install(|| match Site::load_with(root, load) {
            Ok(site) => {
                let built = site.build_in(opts, &pool, teardown);
                teardown.finish(site);
                built
            }
            Err(errors) => Err(pool.with_error(errors).into()),
        })
    }

    /// Renders the site, writing each page except CSS into `stage` as soon as it renders and keeping only its
    /// `OutputFile::Staged` entry. Without a `stage` nothing touches the disk. `scans` holds earlier scans of the
    /// site's code; without it the code is scanned afresh.
    fn render_into(
        &self,
        opts: &RenderOptions,
        stage: Option<&Path>,
        pool: &Pool,
        teardown: Teardown,
        session: Option<&Session<'_>>,
        scans: Option<&ScanCache>,
    ) -> Result<(Output, BuildReport), Failure> {
        // Each page with its position in `self.pages`, which the merge's order comes from. A generator is a pattern
        // for pages, not one, so it is in neither list.
        let (indexed, left_out): (Vec<Positioned>, Vec<Positioned>) = self
            .pages
            .iter()
            .enumerate()
            .filter(|(_, p)| p.generator.is_none())
            .partition(|(_, p)| opts.drafts || !p.draft_excluded);
        let pages: Vec<&Page> = indexed.iter().map(|&(_, p)| p).collect();
        let drafts: Vec<&Page> = left_out.iter().map(|&(_, p)| p).collect();

        // Everything below adds to one list, sorted once at the end, so no stage hides another's errors.
        let mut errors = self.load_errors.clone();
        let (redirects, mut redirect_errors) = redirects::collect(&pages);
        errors.append(&mut redirect_errors);
        let (mut collision_errors, colliding) =
            self.check_collisions(&pages, opts.drafts, &redirects);
        errors.append(&mut collision_errors);
        let redirects = redirects::written(redirects);
        // Without a script that names `collections` nothing reads the items, so only their errors are worked out.
        let (collections, mut items) = if self.items_read.any() {
            let prev = session
                .and_then(|s| {
                    s.collections
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take()
                })
                .unwrap_or_default();
            let (collections, mut collection_errors, built) = collections::build_reusing(
                &pages,
                &self.collections,
                &self.config,
                &self.items_read,
                prev,
                opts.drafts,
            );
            errors.append(&mut collection_errors);
            (collections, built)
        } else {
            errors.extend(collections::check(&pages, &self.collections));
            (rhai::Map::new(), collections::Built::default())
        };
        let prev_terms = items.taxonomies.take();
        // A session keeps its terms for the next render, which takes them whole when everything they are made from is
        // as it was, as after an edit to a page's body that leaves its item as it was.
        let terms_print = session
            .filter(|_| !self.items_read.taxonomies.is_empty())
            .map(|_| {
                self.taxonomies.print(
                    &self.pages,
                    |source| items.print(source),
                    &self.items_read.taxonomies,
                    &self.config,
                    opts.drafts,
                )
            });
        let (fresh, kept_terms) = match (prev_terms, terms_print) {
            (Some(prev), Some(print)) if prev.print == print => (rhai::Map::new(), Some(prev)),
            (prev, print) => {
                // A carrier's item is read again only as a member of a collection whose items are read, so the terms
                // take the others: from this render's items, or from the last render's terms when unchanged there.
                let mut prev = prev.map(collections::KeptTerms::into_items);
                let (terms, shared, at) = self.taxonomies.build_sharing(
                    &self.pages,
                    |page| {
                        if self.items_read.reads_member(page) {
                            return items.item(&page.source).cloned();
                        }
                        if let Some(map) = items.take(&page.source) {
                            return Some(map);
                        }
                        if !items.in_terms(&page.source) {
                            return None;
                        }
                        // The last render's items take only an item those terms hold.
                        let found = prev.as_mut().and_then(|(list, at)| {
                            let at = *at.get(&page.source)? as usize;
                            std::mem::take(list.get_mut(at)?).try_cast::<rhai::Map>()
                        });
                        debug_assert!(found.is_some(), "the last render's terms hold the item");
                        // A release build makes the item again, which is always right.
                        found.or_else(|| {
                            collections::item_for(page, &self.config, opts.drafts)
                                .map_err(|e| errors.push(e))
                                .ok()
                        })
                    },
                    &self.items_read.taxonomies,
                    &self.config,
                    opts.drafts,
                );
                drop(prev);
                match print {
                    Some(print) => {
                        let at = at
                            .into_iter()
                            .map(|(source, at)| (source.to_path_buf(), at))
                            .collect();
                        let kept_terms = collections::KeptTerms {
                            print,
                            terms,
                            items: shared,
                            at,
                        };
                        (rhai::Map::new(), Some(kept_terms))
                    }
                    None => (terms, None),
                }
            }
        };
        let taxonomies = kept_terms.as_ref().map_or(&fresh, |k| &k.terms);

        let index = session
            .and_then(|s| s.index.clone())
            .unwrap_or_else(|| Arc::new(self.page_index(opts.drafts)));
        #[cfg(test)]
        assert!(
            index.entries().eq(self.page_index(opts.drafts).entries()),
            "the caller's page index is the site's"
        );
        let scopes = page::SiteScopes {
            site: &self.site_map,
            data: crate::script::PageData::new(&self.data.value),
            collections: &collections,
            taxonomies: crate::script::PageTaxonomies::new(taxonomies),
            pages: &index,
            items: &items,
            drafts: opts.drafts,
        };
        let stager = stage.map(|dir| Stage::new(dir.to_path_buf()));
        let layouts = Layouts::new(
            &self.root,
            self.config.theme.as_deref(),
            &self.config.ignore,
        );
        let ids_now = |page: &Page| {
            !colliding.is_empty() && colliding.contains(output_key(&page.route.file).as_ref())
        };
        // Writes a rendered page except CSS to the stage, if there is one, keeping none of its text. In a session it
        // also returns the hash of what it wrote, for the next cached build to compare with. A fresh page's text comes
        // as `html`, which becomes its result's text only when it isn't staged.
        let stage_one = |page: &Page,
                         mut done: Rendered,
                         html: Option<String>|
         -> Result<(Rendered, Option<u64>), Failed> {
            let Some(stage) = stager.as_ref().filter(|_| !is_css(&page.route.file)) else {
                if let Some(html) = html {
                    done.html = html.into();
                }
                return Ok((done, None));
            };
            let bytes = html.as_deref().unwrap_or(&done.html).as_bytes();
            if let Err(e) = stage.write(&page.route.file, bytes) {
                // A file that shares a name with a folder can't be written; the collision error already says so.
                if ids_now(page) {
                    done.html = Arc::default();
                    return Ok((done, None));
                }
                return Err(Failed {
                    errors: vec![e],
                    anchors: Arc::unwrap_or_clone(done.anchors),
                });
            }
            let hash = session.map(|_| xxhash_rust::xxh3::xxh3_64(bytes));
            done.html = Arc::default();
            Ok((done, hash))
        };
        let render_one =
            |page: &&Page, assets: &Arc<AssetMap>| -> Result<(Rendered, Option<u64>), Failed> {
                let (html, tree, anchors) = self.render_page(page, &scopes, assets, &layouts)?;
                splice::ensure_no_placeholders(&page.source, &html)
                    .map_err(|e| Failed::from(vec![e]))?;
                let checked = check_html(page, &html, tree, anchors, ids_now(page));
                stage_one(page, checked, Some(html))
            };
        errors.extend(pool.error.clone());
        // What the `pager` of one of a paginated file's pages holds, which for a list of a collection is known only
        // now, with the collections built. Worked out only for a page that is waiting for it or that renders.
        let lists = page::Lists {
            collections: &collections,
            taxonomies,
        };
        let pager_hash = |p: &Page| page::pager_hash(p, lists, opts.drafts);
        // A page skipped for a broken module counts as failed with nothing to add, so a templated partial still imports
        // as empty. Each result comes with whether it was reused.
        let render_all =
            |batch: &[&Page], assets: &Arc<AssetMap>| -> Vec<(Result<Rendered, Failed>, bool)> {
                let Some(session) = session else {
                    return pool.install(|| {
                        batch
                            .par_iter()
                            .map(|p| (render_one(p, assets).map(|(done, _)| done), false))
                            .collect()
                    });
                };
                // Pages whose stored result still stands are reused, and staged like a fresh one; the rest render while
                // recording.
                let mut results: Vec<Option<(Result<Rendered, Failed>, bool)>> = batch
                    .iter()
                    .map(|p| {
                        let reused = session
                            .reuse
                            .reuse(p, assets, ids_now(p), &|| pager_hash(p))?;
                        Some((stage_one(p, reused, None).map(|(done, _)| done), true))
                    })
                    .collect();
                let todo: Vec<(usize, &Page)> = batch
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| results[*i].is_none())
                    .map(|(i, p)| (i, *p))
                    .collect();
                let fresh: Vec<_> = pool.install(|| {
                    todo.par_iter()
                        .map(|&(i, page)| {
                            let (result, deps) =
                                crate::incremental::record::capture(|| render_one(&page, assets));
                            (i, page, result, deps, pager_hash(page))
                        })
                        .collect()
                });
                let mut done = session
                    .done
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                for (i, page, result, deps, pager) in fresh {
                    done.push(Done {
                        key: page.key().owned(),
                        result: result.as_ref().ok().map(|(r, _)| r.clone()),
                        deps,
                        ids_now: ids_now(page),
                        staged: result.as_ref().ok().and_then(|(_, hash)| *hash),
                        pager,
                    });
                    results[i] = Some((result.map(|(done, _)| done), false));
                }
                results
                    .into_iter()
                    .map(|r| r.expect("every page is reused or rendered"))
                    .collect()
            };
        let run_css =
            |jobs: &[(CssJob, bool)], templates: &CssTemplates, assets: Option<&AssetMap>| {
                pool.install(|| {
                    jobs.par_iter()
                        .map(|(job, _)| job.run(&self.config.css, templates, assets))
                        .collect::<Vec<_>>()
                })
            };
        // The last render's output, while every page that gives an entry by its output path is the one that gave it
        // then, so only those that render replace theirs.
        let non_css = || pages.iter().filter(|p| !is_css(&p.route.file));
        let kept = session
            .and_then(|s| {
                s.output
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
            })
            .filter(|k| {
                stage.is_none()
                    && k.pages.len() == non_css().count()
                    && k.pages.iter().zip(non_css()).all(|((key, f), p)| {
                        key.source.as_os_str() == p.source.as_os_str()
                            && key.borrowed().instance == p.key().instance
                            && f.as_os_str() == p.route.file.as_os_str()
                    })
            });
        let (kept, kept_pages) = match kept {
            Some(KeptOutput {
                mut output,
                pages,
                extras,
                ..
            }) => {
                for key in &extras {
                    output.files.remove(key);
                }
                (Some(output), Some(pages))
            }
            None => (None, None),
        };
        let mut m = Merged::new(self, errors, &drafts, stage.is_some(), kept);
        // At most one per Markdown page, so the list never grows by doubling.
        m.page_ids.reserve_exact(
            pages
                .iter()
                .filter(|p| p.kind == PageKind::Markdown)
                .count(),
        );
        let statics = self.static_sources(opts.drafts);
        let mut static_copied = 0;
        // The output names that carry a content hash.
        let mut hashed: HashSet<PathBuf> = HashSet::new();
        if self.config.assets.hash {
            // Each step's output names are known before the next step refers to them: non-CSS files, then
            // stylesheets (which may name those files), then HTML pages (which may name either).
            let content_dir = self.root.join("content");
            let mut map = AssetMap::new(true, &check::base_path(&self.config.base_url));
            let mut copies = Vec::new();
            for (rel, src) in &statics {
                if is_partial_css(rel) {
                    continue;
                }
                // Page-bundle assets under `content/` keep their names.
                let hashable = !src.starts_with(&content_dir) && m.hashable(rel);
                if !is_css(rel) {
                    copies.push((rel, src, hashable));
                } else if let Err(e) = fs::File::open(src) {
                    unreadable(&mut m.errors, &mut map, rel, src, e);
                } else {
                    let job = self.css_job(rel, src, false, CssInput::File);
                    m.css_jobs.push((job, hashable));
                }
            }
            let names = pool.install(|| {
                copies
                    .par_iter()
                    .map(|&(rel, src, hashable)| match hashable {
                        true => assets::hashed_file_name(rel, src),
                        // Opened read-only now so unreadable sources are reported with the page errors.
                        false => fs::File::open(src).map(|_| rel.clone()),
                    })
                    .collect::<Vec<_>>()
            });
            for ((rel, src, hashable), name) in copies.into_iter().zip(names) {
                match name {
                    Ok(name) => {
                        static_copied += 1;
                        if hashable {
                            hashed.insert(name.clone());
                        }
                        map.insert(rel.clone(), name.clone());
                        m.add_extra(name, OutputFile::Copy(src.clone()));
                    }
                    Err(e) => unreadable(&mut m.errors, &mut map, rel, src, e),
                }
            }

            let (css_at, html_at): (Vec<Positioned>, Vec<Positioned>) = indexed
                .iter()
                .copied()
                .partition(|(_, p)| is_css(&p.route.file));
            let css_pages: Vec<&Page> = css_at.iter().map(|&(_, p)| p).collect();
            let html_pages: Vec<&Page> = html_at.iter().map(|&(_, p)| p).collect();
            // Stylesheets get their names only after this step, so naming one from a stylesheet says why it can't.
            let stylesheets = m.css_jobs.iter().map(|(job, _)| job.rel.clone()).chain(
                css_pages
                    .iter()
                    .filter(|p| !is_partial_css(&p.route.file))
                    .map(|p| p.route.file.clone()),
            );
            for rel in stylesheets {
                map.add_pending(rel);
            }
            let assets = Arc::new(map);
            let rendered = render_all(&css_pages, &assets);
            self.merge_rendered(&mut m, &css_at, rendered);

            let mut map = Arc::unwrap_or_clone(assets);
            let jobs = std::mem::take(&mut m.css_jobs);
            let processed = run_css(&jobs, &m.templates, Some(&map));
            for ((job, hashable), result) in jobs.into_iter().zip(processed) {
                match result {
                    Ok(css) => {
                        let name = match hashable {
                            true => assets::hashed_name(&job.rel, css.as_bytes()),
                            false => job.rel.clone(),
                        };
                        map.insert(job.rel, name.clone());
                        if hashable {
                            hashed.insert(name.clone());
                        }
                        m.add_extra(name, OutputFile::Bytes(css.into_bytes().into()));
                    }
                    Err(e) => {
                        m.errors.extend(e);
                        map.insert(job.rel.clone(), job.rel);
                    }
                }
            }
            // A stylesheet that failed to render is already reported, so `asset()` on it isn't a second error.
            for page in &css_pages {
                if !is_partial_css(&page.route.file) && !map.knows(&page.route.file) {
                    map.insert(page.route.file.clone(), page.route.file.clone());
                }
            }

            let rendered = render_all(&html_pages, &Arc::new(map));
            self.merge_rendered(&mut m, &html_at, rendered);
        } else {
            let rendered = render_all(&pages, &self.asset_map(opts.drafts));
            self.merge_rendered(&mut m, &indexed, rendered);
            for (rel, src) in &statics {
                if is_partial_css(rel) {
                    continue;
                }
                // Opened read-only now so unreadable sources are reported with the page errors, not at write time.
                if let Err(e) = fs::File::open(src) {
                    m.errors.push(Error::new(src, e));
                    continue;
                }
                if is_css(rel) {
                    let job = self.css_job(rel, src, false, CssInput::File);
                    m.css_jobs.push((job, false));
                } else {
                    static_copied += 1;
                    m.add_extra(rel.clone(), OutputFile::Copy(src.clone()));
                }
            }
            let jobs = std::mem::take(&mut m.css_jobs);
            let processed = run_css(&jobs, &m.templates, None);
            for ((job, _), result) in jobs.into_iter().zip(processed) {
                match result {
                    Ok(css) => m.add_extra(job.rel, OutputFile::Bytes(css.into_bytes().into())),
                    Err(e) => m.errors.extend(e),
                }
            }
        }
        // Pages whose blocks failed only on an include added no error of their own; each include is reported here.
        // A page in a broken folder is dropped, so it isn't a caller either.
        let broken: HashSet<&Path> = if self.broken_dirs.is_empty() {
            HashSet::new()
        } else {
            self.pages
                .iter()
                .filter(|p| self.in_broken_dir(p))
                .map(|p| p.source.as_path())
                .collect()
        };
        m.errors.extend(
            self.engine
                .take_include_failures(&|caller| broken.contains(caller)),
        );
        // So did blocks that failed only on a module that failed to compile during the render.
        m.errors.extend(self.engine.take_module_failures());
        let Merged {
            mut output,
            mut errors,
            partial_pages,
            mut entries,
            page_ids,
            unscanned,
            mut extras,
            #[cfg(test)]
            written,
            ..
        } = m;

        let mut warnings: Vec<String> = self
            .taxonomies
            .warnings(opts.drafts)
            .map(str::to_string)
            .collect();
        // From page data alone, like the sitemap, so an incremental rebuild writes what a clean one does.
        if !redirects.is_empty() {
            match self.write_redirects(&redirects, &pages, &statics, &mut output, &mut extras) {
                Ok(warning) => warnings.extend(warning),
                Err(e) => errors.push(e),
            }
        }
        if self.config.sitemap && !self.user_provides_sitemap(&pages, &statics) {
            if self.config.base_url.starts_with("http://")
                || self.config.base_url.starts_with("https://")
            {
                let listed: Vec<&&Page> = pages
                    .iter()
                    .filter(|p| {
                        p.route.url != "/404.html"
                            && match p.kind {
                                PageKind::Markdown => true,
                                PageKind::Template { .. } => {
                                    p.route.file.extension().is_some_and(|e| e == "html")
                                }
                            }
                    })
                    .collect();
                let mut sources: Vec<&Path> = listed.iter().map(|p| p.source.as_path()).collect();
                // The pages of a generate file share its source and follow one another.
                sources.dedup();
                let dates = match session {
                    Some(session) => session.git.source_dates(&self.root, &sources),
                    None => lastmod::source_dates(&self.root, &sources),
                };
                let mut urls: Vec<(String, Option<jiff::civil::Date>)> = listed
                    .iter()
                    .map(|p| {
                        (
                            url_for(&self.config.base_url, &p.route.url),
                            dates.get(&p.source).copied(),
                        )
                    })
                    .collect();
                urls.sort_by(|a, b| a.0.cmp(&b.0));
                let key = PathBuf::from("sitemap.xml");
                extras.push(key.clone());
                output.files.insert(
                    key,
                    OutputFile::Bytes(sitemap::render(&urls).into_bytes().into()),
                );
            } else {
                warnings.push(
                    "sitemap.xml skipped: base_url must be absolute (http:// or https://)".into(),
                );
            }
        }

        // From page data and the redirect set alone, so an incremental rebuild gives the same warnings as a clean one.
        // A page built from an item is named by its item too, as the file alone doesn't say which page it is.
        let name = |p: &Page| {
            let source = p.source.strip_prefix(&self.root).unwrap_or(&p.source);
            let source = source.to_string_lossy().replace('\\', "/");
            format!("{source}{}", Item(p.key().instance))
        };
        // Each file that pairs `generate` with `paginate` under a `paginate.address` of its own, with how many of its
        // items have numbered pages that get no redirect, as only each item's page 1 has an address to redirect from.
        let mut unnumbered: Vec<(&Path, usize)> = Vec::new();
        for p in &pages {
            let Some(r) = p.redirects.as_deref() else {
                continue;
            };
            for why in &r.prev_unknown {
                // A generated page can't take `aliases` of its own: its pattern or its item is what can change.
                let fix = match p.instance {
                    Some(_) => "fix the pattern or the item if the page had that address",
                    None => "give it an `aliases` entry if it had a previous address",
                };
                warnings.push(format!("{} gets no redirect from {why}; {fix}", name(p)));
            }
            // Only the default address says where a paginated file's pages 2 onwards were under an alias or a
            // previous address.
            let redirected = match (r.aliases.is_empty(), !r.prev.is_empty()) {
                (false, false) => Some("`aliases`"),
                (true, true) => Some("`prev_address`"),
                (false, true) => Some("`aliases` and `prev_address`"),
                (true, false) => None,
            };
            if let Some(pager) = &p.pager
                && let Some(redirected) = redirected
                && pager.number == NonZeroU32::MIN
                && pager.set.spec.address.is_some()
                && pager.set.split(opts.drafts).pages > NonZeroU32::MIN
            {
                // An item's page, whose redirects come from `generate.prev_address`, counts towards its file's one
                // warning when it has a numbered page in the build, which an address that can't be read for it leaves
                // it without; a file's pages are next to each other.
                if p.instance.is_some() {
                    let numbered = pager
                        .fields(opts.drafts)
                        .urls
                        .iter()
                        .skip(1)
                        .any(|u| !u.is_empty());
                    match unnumbered.last_mut() {
                        _ if !numbered => {}
                        Some((source, items)) if *source == p.source.as_path() => *items += 1,
                        _ => unnumbered.push((p.source.as_path(), 1)),
                    }
                } else {
                    warnings.push(format!(
                        "{} has {redirected} and its own `paginate.address`, so only page 1 gets a redirect; \
                         pages 2 onwards get none",
                        name(p),
                    ));
                }
            }
            // An alias or previous address that is the page's own file only as macOS or Windows reads it gets no
            // redirect: its page would replace the page there, and a rule could send the page to itself on a host
            // that ignores case.
            let mut named: Vec<&str> = Vec::new();
            for from in r.aliases.iter().chain(&r.prev) {
                let file = route_for_address(from).file;
                if file == p.route.file
                    || !same_file(&file, &p.route.file)
                    || named.contains(&&**from)
                {
                    continue;
                }
                named.push(from);
                let lower = |f: &Path| f.to_string_lossy().to_lowercase();
                let (differs, there) = match lower(&file) == lower(&p.route.file) {
                    true => ("only by case", "on macOS and Windows"),
                    false => ("only by case, trailing dots or spaces", "on Windows"),
                };
                warnings.push(format!(
                    "{} gets no redirect from `{from}`, which differs from its address `{}` {differs}, so {there} \
                     it is the page's own file: a host that tells the two apart serves nothing there; remove it, \
                     or give the page an address of its own",
                    name(p),
                    p.route.url,
                ));
            }
        }
        for (source, items) in unnumbered {
            let source = source.strip_prefix(&self.root).unwrap_or(source);
            let items = match items {
                1 => "1 item".to_string(),
                n => format!("{n} items"),
            };
            warnings.push(format!(
                "{} has `generate.prev_address` and its own `paginate.address`, so only each item's first page gets \
                 a redirect; the numbered pages of {items} get none",
                source.to_string_lossy().replace('\\', "/"),
            ));
        }
        // A redirect from a dated page's 0.6 address resolves its warning; the files are gathered only when some
        // page is dated.
        let mut redirected: Option<HashSet<Cow<'_, str>>> = None;
        for p in &pages {
            let Some(dated) = p.dated_url() else {
                continue;
            };
            let redirected = redirected
                .get_or_insert_with(|| redirects.iter().map(|r| output_key(&r.file)).collect());
            if redirected.contains(&output_key(&route_for_address(&dated).file)) {
                continue;
            }
            let stem = p.rel.file_stem().unwrap_or_default().to_string_lossy();
            warnings.push(format!(
                "{} moved from `{dated}` to `{}`: set `slug: {stem}` to keep the 0.6 address, \
                 or redirect from it with `aliases` or `prev_address`",
                name(p),
                p.route.url,
            ));
        }

        if self.config.assets.headers {
            let existing = statics
                .iter()
                .find(|(rel, _)| rel == Path::new("_headers"))
                .map(|(_, src)| (src, fs::read_to_string(src)));
            let existing = match existing {
                Some((_, Ok(text))) => Some(text),
                Some((src, Err(e))) => {
                    errors.push(Error::new(src, e));
                    None
                }
                None => None,
            };
            let files: Vec<(PathBuf, bool)> = output
                .files
                .keys()
                .map(|name| (name.clone(), hashed.contains(name)))
                .collect();
            let base = check::base_path(&self.config.base_url);
            match assets::headers_file(&base, &files, existing.as_deref()) {
                Ok(text) if !text.is_empty() => {
                    let key = PathBuf::from("_headers");
                    extras.push(key.clone());
                    output
                        .files
                        .insert(key, OutputFile::Bytes(text.into_bytes().into()));
                }
                Ok(_) => {}
                Err(msg) => errors.push(Error::new("reuben.toml", ErrorKind::Config(msg))),
            }
        }
        let (mut page_ids, unscanned): (HashMap<_, _>, HashMap<_, _>) =
            if entries.iter().any(|e| !e.anchors.is_empty()) {
                (
                    page_ids.into_iter().collect(),
                    unscanned.into_iter().collect(),
                )
            } else {
                (HashMap::new(), HashMap::new())
            };
        // The ids of a page whose HTML pass was skipped are collected now, and only if a link asks for one.
        // Scanned in parallel, then added in page order, so the errors don't depend on which thread finished first.
        let wanted: Vec<&Page> = entries
            .iter()
            .flat_map(|e| e.anchors.iter().map(|a| a.target.borrowed()))
            .filter_map(|target| unscanned.get(&target).copied())
            .map(|page| (page.key(), page))
            .collect::<BTreeMap<_, _>>()
            .into_values()
            .collect();
        let scanned: Vec<_> = pool.install(|| {
            wanted
                .par_iter()
                .map(|page| {
                    built_html(&output, stage, page)
                        .map(|html| html.map(|html| check::page_ids(&page.source, &html)))
                })
                .collect()
        });
        for (page, result) in wanted.into_iter().zip(scanned) {
            match result {
                Some(Ok(ids)) => {
                    page_ids.insert(page.key(), Arc::new(ids));
                }
                Some(Err(e)) => errors.push(e),
                None => debug_assert!(
                    false,
                    "{} rendered but isn't in the output",
                    page.rel.display()
                ),
            }
        }
        // Unlike `link-target`, this runs on a failed build too: a target that didn't render is skipped, not blamed.
        let mut anchor_findings: Vec<Vec<Finding>> = entries
            .iter()
            .map(|e| {
                let mut found = Vec::new();
                for anchor in e.anchors.iter() {
                    let missing = page_ids
                        .get(&anchor.target.borrowed())
                        .is_some_and(|ids| !ids.contains(&anchor.fragment));
                    let problem = || LinkProblem::NoAnchor {
                        target: index.rel_of(anchor.target.borrowed()).to_path_buf(),
                        item: anchor.target.instance.clone(),
                        fragment: anchor.fragment.clone(),
                    };
                    if missing && anchor.plain {
                        found.push(Finding {
                            path: e.page.source.clone(),
                            instance: check::boxed_instance(e.page.key().instance),
                            location: Some(anchor.location),
                            rule: Rule::LinkTarget,
                            message: problem().to_string(),
                            include: None,
                            built: None,
                        });
                    } else if missing {
                        errors.push(Error {
                            instance: e.page.key().instance.map(|i| Box::new(i.owned())),
                            ..Error::new(
                                &e.page.source,
                                ErrorKind::Link {
                                    problem: problem(),
                                    location: anchor.location,
                                },
                            )
                        });
                    }
                }
                found
            })
            .collect();

        // Each page's findings form one run of the sorted list, since findings sort by page (path, then item) first,
        // so the list is every page's own findings, anchor findings and `link-target` findings, each page sorted on
        // its own, in page order. Pages merge in render order, stylesheets first when hashing; the site's own order,
        // which `entries` point into, is the page order already unless a page under `static/` sorts before
        // `content/`.
        let mut order: Vec<usize> = (0..entries.len()).collect();
        order.sort_unstable_by_key(|&i| entries[i].index);
        if !order.is_sorted_by(|&a, &b| entries[a].page.key() <= entries[b].page.key()) {
            order.sort_by(|&a, &b| entries[a].page.key().cmp(&entries[b].page.key()));
        }
        // A failed build is missing pages, so a link to one would be reported as broken for no fault of the page.
        let check_links = errors.is_empty();
        let base = check::base_path(&self.config.base_url);
        // Each redirect's file and the URL of the page it redirects to, sorted by file, empty without redirects.
        let mut redirect_targets: Vec<(PathBuf, Box<str>)> = redirects
            .iter()
            .map(|r| {
                let to = format!("{}{}", base.trim_end_matches('/'), r.page.route.url);
                (r.file.clone(), to.into_boxed_str())
            })
            .collect();
        redirect_targets.sort();
        let redirect_to = |key: &str| -> Option<&str> {
            let at = redirect_targets
                .binary_search_by(|(file, _)| file.as_path().cmp(Path::new(key)))
                .ok()?;
            Some(&redirect_targets[at].1)
        };
        #[cfg(test)]
        let mut checked = 0;
        #[cfg_attr(not(test), allow(unused_mut))]
        let mut unbuilt = |e: &Entry| -> Vec<Finding> {
            match &e.links {
                Some(links) if check_links => {
                    #[cfg(test)]
                    {
                        checked += 1;
                    }
                    check::unbuilt_links(
                        e.page.key(),
                        &e.page.route.file,
                        &e.page.route.url,
                        &base,
                        links,
                        |key| output.files.contains_key(Path::new(key)),
                        redirect_to,
                    )
                }
                _ => Vec::new(),
            }
        };
        // A page's own findings, moved out when nothing else holds them, as in a plain build, and copied when a
        // session keeps them for the next render. The entry stays `Some`, so it still counts as rendered.
        let take_own = |e: &mut Entry| -> Vec<Finding> {
            match &mut e.findings {
                Some(own) => match Arc::get_mut(own) {
                    Some(own) => std::mem::take(own),
                    None => own.to_vec(),
                },
                None => Vec::new(),
            }
        };
        let run = |mut run: Vec<Finding>, anchors: Vec<Finding>, unbuilt: Vec<Finding>| {
            run.reserve_exact(anchors.len() + unbuilt.len());
            run.extend(anchors);
            run.extend(unbuilt);
            check::sort(&mut run);
            run
        };
        // In a session, while the same pages merged and the output keys and base path are the ones the last render
        // checked against, a page that was reused and asks for no anchor keeps its run in the last render's list,
        // when the caller handed it back; only the others are spliced in.
        let recycled = session.and_then(|s| {
            s.findings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
        });
        let last = session
            .and_then(|s| {
                s.links
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
            })
            .zip(recycled)
            .filter(|(last, list)| {
                check_links
                    && last.len == list.len()
                    && last.base == base
                    && last.pages.len() == order.len()
                    && last.pages.iter().zip(&order).all(|(key, &i)| {
                        let page = entries[i].page.key();
                        key.source.as_os_str() == page.source.as_os_str()
                            && key.borrowed().instance == page.instance
                    })
                    && last.keys.iter().eq(output.files.keys())
                    && last.redirects == redirect_targets
            });
        let done = session.map(|s| {
            s.done
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        let rendered: HashSet<PageKeyRef<'_>> = done
            .iter()
            .flat_map(|d| d.iter().map(|d| d.key.borrowed()))
            .collect();
        let respliced: Vec<usize> = match &last {
            Some(_) => order
                .iter()
                .copied()
                .filter(|&i| {
                    rendered.contains(&entries[i].page.key()) || !entries[i].anchors.is_empty()
                })
                .collect(),
            None => Vec::new(),
        };
        #[cfg(test)]
        let worked;
        let (page_findings, merged, keys) = match last {
            Some((last, mut list)) if respliced.len() <= SPLICE_LIMIT => {
                #[cfg(test)]
                {
                    worked = respliced.len();
                }
                for i in respliced {
                    let own = take_own(&mut entries[i]);
                    let anchors = std::mem::take(&mut anchor_findings[i]);
                    let e = &entries[i];
                    let fresh = run(own, anchors, unbuilt(e));
                    let key = e.page.key();
                    let start = list.partition_point(|f| f.page() < key);
                    let len = list[start..].partition_point(|f| f.page() == key);
                    list.splice(start..start + len, fresh);
                }
                (list, last.pages, last.keys)
            }
            _ => {
                // The link findings are gathered first, so the list is allocated once at its full length and each
                // page's run is moved into it in turn.
                let link_findings: Vec<Vec<Finding>> =
                    order.iter().map(|&i| unbuilt(&entries[i])).collect();
                let len = order.iter().zip(&link_findings).map(|(&i, links)| {
                    let own = entries[i].findings.as_ref().map_or(0, |own| own.len());
                    own + anchor_findings[i].len() + links.len()
                });
                let mut list = Vec::with_capacity(len.sum());
                for (&i, links) in order.iter().zip(link_findings) {
                    let own = take_own(&mut entries[i]);
                    let anchors = std::mem::take(&mut anchor_findings[i]);
                    list.extend(run(own, anchors, links));
                }
                let (merged, keys) = match session {
                    Some(_) if check_links => (
                        order
                            .iter()
                            .map(|&i| entries[i].page.key().owned())
                            .collect(),
                        output.files.keys().cloned().collect(),
                    ),
                    _ => (Vec::new(), Vec::new()),
                };
                #[cfg(test)]
                {
                    worked = order.len();
                }
                (list, merged, keys)
            }
        };
        drop(rendered);
        drop(done);
        if let Some(session) = session.filter(|_| check_links) {
            *session
                .links
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(LinkCache {
                keys,
                base,
                pages: merged,
                redirects: redirect_targets,
                len: page_findings.len(),
                #[cfg(test)]
                checked,
                #[cfg(test)]
                worked,
            });
        }
        let mut findings = page_findings;
        // The scan reads the site's code, not what rendered, so a failed build still reports its reads.
        let fresh;
        let scans = match scans {
            Some(scans) => scans,
            None => {
                fresh = ScanCache::new();
                &fresh
            }
        };
        let script = scan::site_findings(self, pool, scans, opts.drafts);
        if !script.is_empty() {
            findings.extend(script);
            check::sort(&mut findings);
        }
        if let Some(session) = session.filter(|_| errors.is_empty() && stage.is_none()) {
            let all_rendered = entries.iter().all(|e| e.findings.is_some());
            let pages = match kept_pages {
                Some(pages) if all_rendered => pages,
                _ => entries
                    .iter()
                    .filter(|e| e.findings.is_some())
                    .map(|e| (e.page.key().owned(), e.page.route.file.clone()))
                    .collect(),
            };
            *session
                .output
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(KeptOutput {
                output: Output {
                    files: output.files.clone(),
                },
                pages,
                extras,
                #[cfg(test)]
                written,
            });
        }
        // Kept only once every page has rendered, since a page generated from a member takes its item from these.
        if let Some(session) = session
            && self.items_read.any()
        {
            items.taxonomies = kept_terms;
            *session
                .collections
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(items);
        }
        teardown.finish((entries, page_ids, unscanned, index, collections));

        if !errors.is_empty() {
            Error::sort(&mut errors);
            return Err(Failure {
                errors,
                findings,
                warnings,
            });
        }
        let report = BuildReport {
            pages_written: pages.len() - partial_pages,
            static_copied,
            drafts_skipped: drafts.len(),
            warnings,
            findings,
        };
        Ok((output, report))
    }

    /// Adds the rendered `batch`, each page with its position in `self.pages`, to `m`: HTML pages to the output,
    /// stylesheets to the CSS jobs.
    fn merge_rendered<'a>(
        &self,
        m: &mut Merged<'a>,
        batch: &[Positioned<'a>],
        rendered: Vec<(Result<Rendered, Failed>, bool)>,
    ) {
        for (&(index, page), (result, reused)) in batch.iter().zip(rendered) {
            let is_partial = is_partial_css(&page.route.file);
            m.partial_pages += usize::from(is_partial);
            let result = match result {
                Err(_) if self.in_broken_dir(page) => Err(Failed::default()),
                other => other,
            };
            if is_css(&page.route.file) {
                let text = result
                    .as_ref()
                    .map_or_else(|_| String::new(), |r| r.html.to_string());
                m.templates
                    .rendered
                    .insert(css::normalize(&page.source), text);
            }
            match result {
                Ok(_) if is_partial => {}
                Ok(done) if is_css(&page.route.file) => {
                    let job = self.css_job(
                        &page.route.file,
                        &page.source,
                        page.from_static,
                        CssInput::Text(done.html.to_string()),
                    );
                    let hashable = m.hashable(&page.route.file);
                    m.css_jobs.push((job, hashable));
                }
                Ok(done) => {
                    m.entries.push(Entry {
                        page,
                        index,
                        findings: Some(done.findings),
                        links: Some(done.links),
                        anchors: done.anchors,
                    });
                    if page.kind == PageKind::Markdown {
                        match done.ids {
                            Some(ids) => {
                                m.page_ids.push((page.key(), ids));
                            }
                            None => {
                                m.unscanned.push((page.key(), page));
                            }
                        }
                    }
                    if m.staged {
                        m.output
                            .files
                            .insert(page.route.file.clone(), OutputFile::Staged);
                    } else if !(reused && m.kept) {
                        #[cfg(test)]
                        {
                            m.written += 1;
                        }
                        m.output
                            .files
                            .insert(page.route.file.clone(), OutputFile::Bytes(done.html.into()));
                    }
                }
                Err(mut failed) => {
                    m.errors.append(&mut failed.errors);
                    m.entries.push(Entry {
                        page,
                        index,
                        findings: None,
                        links: None,
                        anchors: Arc::new(failed.anchors),
                    });
                }
            }
        }
    }

    /// Renders the site and swaps it into `opts.out`. A failed build leaves the previous output untouched.
    pub fn build(&self, opts: &BuildOptions) -> Result<BuildReport, Failure> {
        let pool = Pool::new(opts.jobs);
        pool.install(|| self.build_in(opts, &pool, Teardown::Drop))
    }

    /// `build`, on `pool`.
    fn build_in(
        &self,
        opts: &BuildOptions,
        pool: &Pool,
        teardown: Teardown,
    ) -> Result<BuildReport, Failure> {
        let staging = check_out_dir(&opts.out).and_then(|()| prepare_staging(&opts.out));
        let rendered = self.render_into(
            &RenderOptions {
                drafts: opts.drafts,
                jobs: opts.jobs,
            },
            staging.as_deref().ok(),
            pool,
            teardown,
            None,
            None,
        );
        let (output, report, staging) = match (rendered, staging) {
            (Ok((output, report)), Ok(staging)) => (output, report, staging),
            (Ok((_, report)), Err(e)) => {
                return Err(Failure {
                    errors: vec![e],
                    findings: report.findings,
                    warnings: report.warnings,
                });
            }
            (Err(mut failure), staging) => {
                match staging {
                    Ok(staging) => {
                        let _ = fs::remove_dir_all(staging);
                    }
                    Err(e) => failure.errors.push(e),
                }
                Error::sort(&mut failure.errors);
                return Err(failure);
            }
        };
        // Pages are already in `staging`; `out` changes only when the swap succeeds.
        let left = finish_atomic(&output, &opts.out, &staging);
        teardown.finish(output);
        let left = left.map_err(|errors| Failure {
            errors,
            findings: report.findings.clone(),
            warnings: report.warnings.clone(),
        })?;
        // The new output is in place, so leftovers of the old one are only warnings; the next build retries them.
        let mut report = report;
        report.warnings.extend(left.iter().map(ToString::to_string));
        Ok(report)
    }

    /// The page a user means by a source path relative to the site root (`content/blog/x.md`), a path relative to
    /// `content/` (`blog/x.md`) or a URL (`/blog/x/`). Drafts are found too, and a URL finds the pages a `generate`
    /// or `paginate` file makes; a path finds the file itself: a `generate` file, or a paginated file's page 1.
    pub fn find_page(&self, query: &str) -> Option<&Page> {
        let query = query.trim();
        let query = query.strip_prefix("./").unwrap_or(query);
        if query.starts_with('/') {
            let url = query.trim_end_matches('/');
            // A generator has no address of its own: its empty route would otherwise match `/`.
            return self.pages.iter().find(|p| {
                p.generator.is_none()
                    && (p.route.url == query || p.route.url.trim_end_matches('/') == url)
            });
        }
        let joined = |p: &Path| {
            p.components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/")
        };
        self.pages.iter().find(|p| {
            p.source == Path::new(query)
                || p.source
                    .strip_prefix(&self.root)
                    .is_ok_and(|rel| joined(rel) == query)
                || (!p.from_static && joined(&p.rel) == query)
        })
    }

    /// Whether `page` binds a module that failed while the site loaded. Such a page isn't rendered: its calls into the
    /// module would only fail and bury the module's own error, which is reported once.
    pub(crate) fn binds_failed_module(&self, page: &Page) -> bool {
        let registry = self.engine.module_registry();
        page.modules.iter().any(|b| registry.failed_at_load(&b.key))
    }

    /// Whether `page` runs a folder script that doesn't parse. Such a page isn't rendered, as one binding a failed
    /// module isn't, so the script's error is reported once.
    pub(crate) fn runs_failed_script(&self, page: &Page) -> bool {
        !self.failed_scripts.is_empty()
            && page.scripts.iter().any(|s| self.failed_scripts.contains(s))
    }

    pub(crate) fn in_broken_dir(&self, page: &Page) -> bool {
        !page.from_static
            && page
                .rel
                .parent()
                .is_some_and(|dir| dirs::under_broken(&self.broken_dirs, dir))
    }

    /// Adds a redirect page at each redirect's file, with `[redirects] pages`, and the rules to `_redirects` after the
    /// site's own, with `rules`; every key goes into `extras`. Returns the warning for more rules than Cloudflare reads,
    /// or the error for a `_redirects` that a template builds or that can't be read.
    fn write_redirects(
        &self,
        redirects: &[redirects::Redirect],
        pages: &[&Page],
        statics: &[(PathBuf, PathBuf)],
        output: &mut Output,
        extras: &mut Vec<PathBuf>,
    ) -> Result<Option<String>, Error> {
        let base = check::base_path(&self.config.base_url);
        if self.config.redirects.pages {
            let prefix = base.trim_end_matches('/');
            let absolute = self.config.base_url.starts_with("http://")
                || self.config.base_url.starts_with("https://");
            // Each file once, though a page may name it in two spellings, such as `/x` and `/x.html`.
            let mut written: HashSet<Cow<'_, str>> = HashSet::new();
            for r in redirects {
                // A redirect over a real output is already an error, and isn't written over it.
                if output.files.contains_key(&r.file) || !written.insert(output_key(&r.file)) {
                    continue;
                }
                let url = assets::percent_encode(&r.page.route.url);
                let href = format!("{prefix}{url}");
                let canonical = match absolute {
                    true => url_for(&self.config.base_url, &url),
                    false => href.clone(),
                };
                let title = match r.page.front_matter.title.as_str() {
                    "" => r.page.route.url.as_str(),
                    title => title,
                };
                let html = redirects::page_html(title, &href, &canonical);
                extras.push(r.file.clone());
                output
                    .files
                    .insert(r.file.clone(), OutputFile::Bytes(html.into_bytes().into()));
            }
        }
        if !self.config.redirects.rules {
            return Ok(None);
        }
        let key = Path::new("_redirects");
        if let Some(template) = pages.iter().find(|p| p.route.file == key) {
            return Err(Error::new(
                &template.source,
                ErrorKind::Config(
                    "builds `_redirects` from a template, so the rules for pages' `aliases` and `prev_address` \
                     can't be added to it; make it a plain static file, or set `[redirects] rules = false`"
                        .into(),
                ),
            ));
        }
        let existing = match statics.iter().find(|(rel, _)| rel == key) {
            Some((_, src)) => Some(fs::read_to_string(src).map_err(|e| match e.kind() {
                io::ErrorKind::InvalidData => Error::new(
                    src,
                    ErrorKind::Config(
                        "isn't UTF-8, so the rules for pages' `aliases` and `prev_address` can't be added to it; \
                         save it as UTF-8, or set `[redirects] rules = false`"
                            .into(),
                    ),
                ),
                _ => Error::new(src, e),
            })?),
            None => None,
        };
        let (text, count) = redirects::rules_text(&base, redirects, existing.as_deref());
        extras.push(key.to_path_buf());
        output.files.insert(
            key.to_path_buf(),
            OutputFile::Bytes(text.into_bytes().into()),
        );
        Ok((count > redirects::CLOUDFLARE_RULES).then(|| {
            format!(
                "_redirects has {count} rules, but Cloudflare Pages reads at most {},{:03}; \
                 Netlify reads them all, or set `[redirects] rules = false` and serve them some other way",
                redirects::CLOUDFLARE_RULES / 1000,
                redirects::CLOUDFLARE_RULES % 1000,
            )
        }))
    }

    /// A page or copied file that already writes `sitemap.xml` (any case) takes the place of the generated one.
    fn user_provides_sitemap(&self, pages: &[&Page], statics: &[(PathBuf, PathBuf)]) -> bool {
        let is_sitemap = |p: &Path| p.to_string_lossy().eq_ignore_ascii_case("sitemap.xml");
        pages.iter().any(|p| is_sitemap(&p.route.file))
            || statics.iter().any(|(rel, _)| is_sitemap(rel))
    }

    /// Renders one page or template to its final output text, layout included. A Markdown page also returns what the
    /// tree pass found in its final body tree. `layouts` is shared by every page of one render.
    /// A page that binds a module that failed at load, or fails after importing one, fails with no errors of its own:
    /// the module's error, reported once at load, explains it.
    pub(crate) fn render_page(
        &self,
        page: &Page,
        scopes: &page::SiteScopes<'_>,
        assets: &Arc<AssetMap>,
        layouts: &Layouts,
    ) -> Result<(String, Option<TreeReport>, Vec<AnchorRequest>), Failed> {
        // A module the page binds is an input even if no block calls it: it failing to compile skips the page.
        for binding in page.modules.iter() {
            crate::incremental::record::note_file(&binding.key);
        }
        // So is each folder script: one that doesn't parse is reported once, on its own file.
        for script in page.scripts.iter() {
            crate::incremental::record::note_file(script);
        }
        if self.binds_failed_module(page) || self.runs_failed_script(page) {
            return Err(Failed::default());
        }
        // Rayon reuses threads, so misses left by an earlier page must not leak into this one.
        take_asset_misses();
        // A page that ran into a data race renders again with its own copies of its constants, so only that render's
        // failed modules, misses and recorded inputs count.
        let (result, reached_failed) = crate::script::retry::on_race(
            || {
                watch_failed_modules(|| {
                    with_link_context(self.link_context(page, scopes.pages, assets), || {
                        self.render_page_in_context(page, scopes, layouts)
                    })
                })
            },
            |(result, _)| result.is_err(),
        );
        if reached_failed && result.is_err() {
            take_asset_misses();
            return Err(Failed::default());
        }
        // A miss in a layout or include is reported there, once per call site however many pages use it: `Error::sort`
        // drops the repeats other pages add.
        let mut seen = HashSet::new();
        let misses: Vec<Error> = take_asset_misses()
            .into_iter()
            .filter(|m| seen.insert((m.file.clone(), m.location, m.miss.spec.clone())))
            .map(|m| {
                let path = if m.file.as_os_str().is_empty() {
                    page.source.clone()
                } else {
                    m.file
                };
                let kind = ErrorKind::Asset {
                    spec: m.miss.spec,
                    location: m.location,
                    stylesheet: m.miss.stylesheet,
                };
                Error::new(path, kind)
            })
            .collect();
        if misses.is_empty() {
            return result;
        }
        // A page that rendered still hands over its anchors, so its broken anchors are reported in the same run.
        let mut failed = match result {
            Ok((_, _, anchors)) => Failed {
                errors: Vec::new(),
                anchors,
            },
            Err(failed) => failed,
        };
        failed.errors.extend(misses);
        Err(failed)
    }

    /// A map for `asset()` that names every static file and template stylesheet by its source path. A hashing build
    /// makes its own as it goes.
    pub(crate) fn asset_map(&self, drafts: bool) -> Arc<AssetMap> {
        let mut map = AssetMap::new(
            self.config.assets.hash,
            &check::base_path(&self.config.base_url),
        );
        let stylesheets = self
            .pages
            .iter()
            .filter(|p| (drafts || !p.draft_excluded) && is_css(&p.route.file))
            .map(|p| p.route.file.clone());
        let statics = self.static_sources(drafts).into_iter().map(|(rel, _)| rel);
        for rel in statics.chain(stylesheets) {
            if !is_partial_css(&rel) {
                map.insert(rel.clone(), rel);
            }
        }
        Arc::new(map)
    }

    /// What `url_for` and `markdown()` resolve source links against while `page` is being evaluated.
    pub(crate) fn link_context(
        &self,
        page: &Page,
        index: &Arc<PageIndex>,
        assets: &Arc<AssetMap>,
    ) -> LinkContext {
        LinkContext {
            index: Arc::clone(index),
            page_rel: page.rel.clone(),
            base_path: check::base_path(&self.config.base_url),
            markdown: self.config.markdown.clone(),
            assets: Arc::clone(assets),
        }
    }

    fn render_page_in_context(
        &self,
        page: &Page,
        scopes: &page::SiteScopes<'_>,
        layouts: &Layouts,
    ) -> Result<(String, Option<TreeReport>, Vec<AnchorRequest>), Failed> {
        let (body, mut scope, layout_name, tree, anchors, toc) = match page.kind {
            PageKind::Markdown => {
                let page::RenderedBody {
                    doc,
                    scope,
                    outputs,
                    toc,
                    anchors,
                } = page::render_body(page, &self.engine, &self.config, scopes)?;
                let name = page
                    .front_matter
                    .layout
                    .as_deref()
                    .or_else(|| collections::layout_of(&page.rel, &self.config));
                let tree = check::tree_pass(page.key(), &page.rules, &doc, &outputs);
                (
                    html::render_opts(&doc, &html::HtmlOptions::from(&self.config.markdown)),
                    scope,
                    name,
                    Some(tree),
                    anchors,
                    toc,
                )
            }
            PageKind::Template { escape } => {
                let (text, scope) = template::render(
                    page,
                    escape,
                    is_html(page),
                    &self.engine,
                    &self.config,
                    scopes,
                )?;
                // Folder defaults and collection layouts are meant for pages, so only a layout the template names
                // itself wraps it; otherwise its output is written as-is.
                let own = page.front_matter_sources.get("layout") == Some(&page.source);
                let name = page.front_matter.layout.as_deref().filter(|_| own);
                if name.is_none() {
                    return Ok((text, None, Vec::new()));
                }
                (text, scope, name, None, Vec::new(), Vec::new())
            }
        };
        let failed = |errors| Failed {
            errors,
            anchors: anchors.clone(),
        };
        let layout = layouts.find(layout_name).map_err(|mut e| {
            e.path.clone_from(&page.source);
            failed(vec![e])
        })?;
        let html = match (layout, page.kind) {
            (Some(path), kind) => {
                // A template page has no table of contents, so its layout's headings avoid every id its output holds.
                let taken = match kind {
                    PageKind::Markdown => layout::Taken::Toc(&toc),
                    PageKind::Template { .. } if is_html(page) => layout::Taken::ContentIds,
                    PageKind::Template { .. } => layout::Taken::Nothing,
                };
                layout::render_layout(
                    &path,
                    page.key(),
                    layouts,
                    &self.engine,
                    &mut scope,
                    Html::new(body),
                    taken,
                )
                .map_err(failed)?
            }
            (None, PageKind::Markdown) => builtin_page(&PageShell {
                title: &page.front_matter.title,
                lang: "en",
                description: page.front_matter.description.as_deref(),
                body: &body,
                body_has_h1: tree.as_ref().is_some_and(|t| t.has_h1),
            }),
            (None, PageKind::Template { .. }) => body,
        };
        Ok((html, tree, anchors))
    }

    fn css_job(
        &self,
        rel: &Path,
        src: &Path,
        template_from_static: bool,
        input: CssInput,
    ) -> CssJob {
        let (root, overrides) = css::css_root(
            &self.root,
            self.config.theme.as_deref(),
            src,
            template_from_static,
        );
        CssJob {
            rel: rel.to_path_buf(),
            path: src.to_path_buf(),
            root,
            overrides,
            input,
        }
    }

    /// Every file to copy as (path relative to the output, source). Theme files come first and a site file at the
    /// same path replaces one, so only two files within the site can collide.
    /// Content assets are included unless a drafted folder hides them and `drafts` is off.
    fn static_sources(&self, drafts: bool) -> Vec<(PathBuf, PathBuf)> {
        let theme_dir = self.config.theme.as_ref().map(|t| t.join("static"));
        let templated: HashSet<&Path> = self
            .pages
            .iter()
            .filter(|p| p.from_static)
            .map(|p| p.rel.as_path())
            .collect();
        let theme = theme_dir.iter().flat_map(|dir| {
            self.theme_static_files
                .iter()
                .filter(|rel| {
                    !self.static_files.contains(rel) && !templated.contains(rel.as_path())
                })
                .map(|rel| (rel.clone(), dir.join(rel)))
        });
        let site_dir = self.root.join("static");
        let site = self
            .static_files
            .iter()
            // A static template's sidecar script is source, not an asset.
            .filter(|rel| !is_static_sidecar(&self.pages, &site_dir, rel))
            .map(|rel| (rel.clone(), site_dir.join(rel)));
        let content_dir = self.root.join("content");
        let assets = self
            .content_assets
            .iter()
            .filter(move |(_, hidden)| drafts || !hidden)
            .map(move |(rel, _)| (rel.clone(), content_dir.join(rel)));
        theme.chain(site).chain(assets).collect()
    }

    /// Fails if two sources (pages or static files) would write the same output file, or if a redirect's file is one
    /// of theirs or clashes with one as a file or folder. Also returns the colliding output paths as their
    /// [`output_key`]s; a redirect never joins them, as it is simply not written.
    pub(crate) fn check_collisions(
        &self,
        pages: &[&Page],
        drafts: bool,
        redirects: &[redirects::Redirect],
    ) -> (Vec<Error>, HashSet<String>) {
        let statics = self.static_sources(drafts);
        // Each output with the page that writes it, as a file can be the source of several pages.
        let sources = pages
            .iter()
            .map(|p| (p.route.file.as_path(), p.key()))
            .chain(
                statics
                    .iter()
                    .map(|(f, s)| (f.as_path(), PageKeyRef::of_file(s))),
            );

        // Keyed case-insensitively: on macOS and Windows `Notes/` and `notes/` are the same directory, and a site
        // that relies on the difference can't be deployed portably anyway.
        let mut seen: HashMap<Cow<'_, str>, (&Path, PageKeyRef<'_>)> =
            HashMap::with_capacity(pages.len() + statics.len());
        let mut repeats: HashMap<Cow<'_, str>, Vec<(&Path, PageKeyRef<'_>)>> = HashMap::new();
        // Each key with its first source, in the sources' order, which follows the pages in memory more closely than
        // the map's order does.
        let mut firsts: Vec<(Cow<'_, str>, PageKeyRef<'_>)> = Vec::with_capacity(seen.capacity());
        let mut errors = Vec::new();
        let mut colliding = HashSet::new();
        for (file, source) in sources {
            if is_reserved(file) {
                errors.push(Error::on_page(
                    source,
                    ErrorKind::ReservedOutputPath(file.to_path_buf()),
                ));
            }
            match seen.entry(output_key(file)) {
                hash_map::Entry::Occupied(first) => {
                    repeats
                        .entry(first.key().clone())
                        .or_default()
                        .push((file, source));
                }
                hash_map::Entry::Vacant(slot) => {
                    firsts.push((slot.key().clone(), source));
                    slot.insert((file, source));
                }
            }
        }

        // One error per output file, on the first source in path order and naming the rest.
        let mut collisions: Vec<Vec<(&Path, PageKeyRef<'_>)>> = Vec::with_capacity(repeats.len());
        for (key, mut group) in repeats {
            group.push(seen[&key]);
            group.sort_by_key(|&(_, source)| source);
            colliding.insert(key.into_owned());
            collisions.push(group);
        }
        collisions.sort_by_key(|group| group[0].1);
        for group in collisions {
            let (file, source) = group[0];
            errors.push(Error::on_page(
                source,
                ErrorKind::OutputCollision {
                    others: group[1..].iter().map(|&(_, s)| s.owned()).collect(),
                    file: file.to_path_buf(),
                },
            ));
        }

        // A file can't share a name with a folder holding another output.
        let mut clashes: HashMap<&str, (PageKeyRef<'_>, &Path, BTreeSet<PageKeyRef<'_>>)> =
            HashMap::new();
        for &(ref key, inside) in &firsts {
            for name in key_folders(key) {
                if let Some((owned, &(file, source))) = seen.get_key_value(name) {
                    clashes
                        .entry(owned.as_ref())
                        .or_insert_with(|| (source, file, BTreeSet::new()))
                        .2
                        .insert(inside);
                    colliding.insert(name.to_owned());
                    colliding.insert(key.to_string());
                }
            }
        }
        let mut clashes: Vec<_> = clashes.into_values().collect();
        clashes.sort();
        errors.extend(clashes.into_iter().map(|(source, file, inside)| {
            Error::on_page(
                source,
                ErrorKind::OutputFolderCollision {
                    file: file.to_path_buf(),
                    inside: inside.into_iter().map(PageKeyRef::owned).collect(),
                },
            )
        }));
        if !redirects.is_empty() {
            errors.extend(redirect_clashes(redirects, &seen, &firsts));
            errors.extend(over_static_indexes(redirects, &seen, &statics));
        }
        (errors, colliding)
    }
}

/// An error for each redirect from a static folder index's other form, such as `/docs` for `static/docs/index.html`,
/// which hosts send to the folder. Pages' other forms are `redirects::collect`'s.
fn over_static_indexes(
    redirects: &[redirects::Redirect],
    seen: &HashMap<Cow<'_, str>, (&Path, PageKeyRef<'_>)>,
    statics: &[(PathBuf, PathBuf)],
) -> Vec<Error> {
    let static_sources: HashSet<PageKeyRef<'_>> = statics
        .iter()
        .map(|(_, s)| PageKeyRef::of_file(s))
        .collect();
    redirects
        .iter()
        .filter(|r| !r.implicit && !r.from.ends_with('/') && !r.from.ends_with(".html"))
        .filter_map(|r| {
            let index = route_for_address(&format!("{}/", r.from)).file;
            let &(_, source) = seen.get(output_key(&index).as_ref())?;
            static_sources.contains(&source).then(|| {
                Error::on_page(
                    r.page.key(),
                    ErrorKind::RedirectOverOtherForm {
                        from: r.from.to_string(),
                        page: source.owned(),
                    },
                )
            })
        })
        .collect()
}

/// The errors for redirects whose file is one a page or static file builds, or shares a name with a folder holding
/// one, or is inside the `__reuben/` folder. `seen` and `firsts` are `check_collisions`'s.
fn redirect_clashes(
    redirects: &[redirects::Redirect],
    seen: &HashMap<Cow<'_, str>, (&Path, PageKeyRef<'_>)>,
    firsts: &[(Cow<'_, str>, PageKeyRef<'_>)],
) -> Vec<Error> {
    let keys: Vec<Cow<'_, str>> = redirects.iter().map(|r| output_key(&r.file)).collect();
    let mut by_key: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, key) in keys.iter().enumerate() {
        by_key.entry(key).or_default().push(i);
    }
    // For each redirect, the sources it clashes with.
    let mut named: Vec<BTreeSet<PageKeyRef<'_>>> = vec![BTreeSet::new(); redirects.len()];
    // An implicit redirect writes no file, so it clashes only with a page or static file at its own address, which
    // hosts would serve in place of the page; folders around it are left alone.
    for (i, key) in keys.iter().enumerate() {
        let above = key_folders(key)
            .filter(|_| !redirects[i].implicit)
            .filter_map(|name| seen.get(name));
        for &(_, source) in seen.get(key.as_ref()).into_iter().chain(above) {
            named[i].insert(source);
        }
    }
    // A redirect's file can also be a folder holding a page or static file.
    for (key, inside) in firsts {
        for name in key_folders(key) {
            for &i in by_key.get(name).into_iter().flatten() {
                if !redirects[i].implicit {
                    named[i].insert(*inside);
                }
            }
        }
    }
    let mut errors = Vec::new();
    // An implicit redirect writes no file; its page's own reserved file is reported already. A page's spellings of
    // one file, such as `/__reuben/x/` and `/__Reuben/x/`, are one error.
    let mut reserved: HashSet<(PageKeyRef<'_>, &str)> = HashSet::new();
    for (r, key) in redirects.iter().zip(&keys) {
        if r.implicit || !is_reserved(&r.file) || !reserved.insert((r.page.key(), key)) {
            continue;
        }
        errors.push(Error::on_page(
            r.page.key(),
            ErrorKind::ReservedOutputPath(r.file.clone()),
        ));
    }
    // One page's spellings of one file, such as `/x` and `/x.html`, clash once, named by the first in `from` order
    // that is written, so the error names an address that gets a rule.
    let mut order: Vec<usize> = (0..redirects.len()).collect();
    order.sort_by_key(|&i| redirects[i].implicit);
    let mut reported: HashSet<(PageKeyRef<'_>, &str)> = HashSet::new();
    for i in order {
        let r = &redirects[i];
        if !reported.insert((r.page.key(), &keys[i])) {
            continue;
        }
        errors.extend(named[i].iter().map(|source| {
            Error::on_page(
                r.page.key(),
                ErrorKind::RedirectOverPage {
                    from: r.from.to_string(),
                    page: source.owned(),
                },
            )
        }));
    }
    errors
}

impl Site {
    /// Renders every page in the build, one after another on this thread, each under its own recording frame, and
    /// returns each page's source, whether it rendered, and what it resolved.
    #[cfg(test)]
    pub(crate) fn render_recorded(&self) -> Vec<(PathBuf, bool, crate::incremental::record::Deps)> {
        let pages: Vec<&Page> = self
            .pages
            .iter()
            .filter(|p| !p.draft_excluded && p.generator.is_none())
            .collect();
        let read = self.items_read.with_every_collection();
        let (collections, _, items) = collections::build_reusing(
            &pages,
            &self.collections,
            &self.config,
            &read,
            collections::Built::default(),
            false,
        );
        let taxonomies = self.taxonomies.build(
            &self.pages,
            |page| items.item(&page.source).cloned(),
            &read.taxonomies,
            &self.config,
            false,
        );
        let index = Arc::new(self.page_index(false));
        let scopes = page::SiteScopes {
            site: &self.site_map,
            data: crate::script::PageData::new(&self.data.value),
            collections: &collections,
            taxonomies: crate::script::PageTaxonomies::new(&taxonomies),
            pages: &index,
            items: &items,
            drafts: false,
        };
        let assets = self.asset_map(false);
        let layouts = Layouts::new(
            &self.root,
            self.config.theme.as_deref(),
            &self.config.ignore,
        );
        pages
            .iter()
            .map(|page| {
                let (result, deps) = crate::incremental::record::capture(|| {
                    self.render_page(page, &scopes, &assets, &layouts)
                });
                (page.source.clone(), result.is_ok(), deps)
            })
            .collect()
    }
}

/// Whether `page` is an HTML page: every Markdown page, and a template page built to a `.html` file. Only these are
/// checked, and only these get heading ids unique on the page.
fn is_html(page: &Page) -> bool {
    match page.kind {
        PageKind::Markdown => true,
        PageKind::Template { .. } => page.route.file.extension().is_some_and(|e| e == "html"),
    }
}

/// Runs the HTML pass on a page's finished text, with the tree pass's findings. Only HTML pages are checked:
/// Markdown pages and `.html` templates. Other templates are CSS, XML and the like.
///
/// With every HTML-pass rule off the pass has nothing to find, so it is skipped and the page's ids are left to be
/// collected later, only if a link asks for one. `ids_now` collects them anyway, for a page whose output another
/// file may replace before then.
///
/// The result's text is left empty, for the caller to fill in unless it stages the page.
fn check_html(
    page: &Page,
    html: &str,
    tree: Option<TreeReport>,
    anchors: Vec<AnchorRequest>,
    ids_now: bool,
) -> Rendered {
    if !is_html(page) {
        return Rendered::unchecked();
    }
    let (mut findings, reported_ids) =
        tree.map_or_else(Default::default, |t| (t.findings, t.reported_ids));
    if !page.rules.any_html_rule() {
        check::presort(&mut findings);
        let ids = ids_now.then(|| Arc::new(check::page_ids(&page.source, html)));
        return Rendered {
            html: Arc::default(),
            findings: Arc::new(findings),
            links: Arc::default(),
            ids,
            anchors: Arc::new(anchors),
        };
    }
    let report = check::html_pass(
        page.key(),
        &page.route.file,
        html,
        &page.rules,
        &reported_ids,
    );
    findings.extend(report.findings);
    check::presort(&mut findings);
    Rendered {
        html: Arc::default(),
        findings: Arc::new(findings),
        links: Arc::new(report.links),
        ids: Some(Arc::new(report.ids)),
        anchors: Arc::new(anchors),
    }
}

/// The finished HTML of a rendered page: from `output`, or read back from `stage` if it was streamed there. Its
/// output path must be its own, which a page whose path collides doesn't have. `None` if the page isn't in `output`.
fn built_html(output: &Output, stage: Option<&Path>, page: &Page) -> Option<Result<String, Error>> {
    match (output.files.get(&page.route.file), stage) {
        (Some(OutputFile::Bytes(bytes)), _) => {
            Some(Ok(String::from_utf8_lossy(bytes).into_owned()))
        }
        (Some(OutputFile::Staged), Some(stage)) => {
            let path = stage.join(&page.route.file);
            Some(fs::read_to_string(&path).map_err(|e| Error::new(path, e)))
        }
        _ => None,
    }
}

/// Which of `names`, such as `collections`, any script a render may run names: a Markdown page's body when it has a
/// block opener, a template page's body, a sidecar, any file in the site's or the theme's `layouts/` (comments and
/// unused layouts included), a folder script, or a module as it was compiled. A script or layout that can't be read
/// counts as naming every one.
///
/// When none names `collections` or `taxonomies`, no page can read another's summary or toc through it, because a
/// script reaches a scope variable only by naming it: `eval` is disabled, scripts can't list their scope,
/// `markdown()` never runs blocks so no script text is built at run time, and modules can't see a page's constants,
/// as each is evaluated from an empty scope (`global::collections` fails there).
fn scripts_name<const N: usize>(
    root: &Path,
    config: &Config,
    pages: &[Page],
    engine: &ScriptEngine,
    names: [&str; N],
) -> [bool; N] {
    let mut named = Named {
        names,
        found: names.map(|name| engine.modules_mention(name)),
    };
    if named.all() {
        return named.found;
    }
    // Each step returns whether every name is found, so the scan stops there.
    let file = |named: &mut Named<'_, N>, path: &Path| match fs::read_to_string(path) {
        Ok(text) => named.text(&text),
        Err(_) => named.unknown(),
    };
    let in_page = |named: &mut Named<'_, N>, page: &Page| {
        let blocks = match page.kind {
            PageKind::Markdown => markdown::has_blocks(&page.body),
            PageKind::Template { .. } => true,
        };
        (blocks && named.text(&page.body))
            || page.sidecar.as_deref().is_some_and(|s| file(named, s))
    };
    if pages.iter().any(|page| in_page(&mut named, page)) {
        return named.found;
    }
    // Pages in one folder share their folder scripts, so each is read once.
    let scripts: HashSet<&Path> = pages
        .iter()
        .flat_map(|p| p.scripts.iter().map(PathBuf::as_path))
        .collect();
    if scripts.into_iter().any(|script| file(&mut named, script)) {
        return named.found;
    }
    for dir in [Some(root), config.theme.as_deref()].into_iter().flatten() {
        let layouts = dir.join("layouts");
        let all = match fs::read_dir(&layouts) {
            Ok(mut entries) => entries.any(|entry| match entry {
                Ok(entry) => {
                    let path = entry.path();
                    // An ignored layout is never used, so it can't name anything.
                    path.is_file()
                        && config.ignore.ignores_at(root, &path).is_none()
                        && file(&mut named, &path)
                }
                Err(_) => named.unknown(),
            }),
            Err(e) => e.kind() != io::ErrorKind::NotFound && named.unknown(),
        };
        if all {
            break;
        }
    }
    named.found
}

/// Which of the names a scan looks for it has found.
struct Named<'n, const N: usize> {
    names: [&'n str; N],
    found: [bool; N],
}

impl<const N: usize> Named<'_, N> {
    /// Notes the names `text` holds; whether every name is now found.
    fn text(&mut self, text: &str) -> bool {
        for (found, name) in self.found.iter_mut().zip(self.names) {
            *found |= text.contains(name);
        }
        self.all()
    }

    /// Code that can't be read may name anything.
    fn unknown(&mut self) -> bool {
        self.found = [true; N];
        true
    }

    fn all(&self) -> bool {
        self.found.iter().all(|f| *f)
    }
}

/// The `folder` (`modules` or `includes`) of the theme and the site, where each exists, lowest precedence first.
pub(crate) fn shared_dirs(root: &Path, config: &Config, folder: &str) -> Vec<PathBuf> {
    config
        .theme
        .iter()
        .map(|t| t.join(folder))
        .chain([root.join(folder)])
        .filter(|d| d.is_dir())
        .collect()
}

/// Reports an unreadable static file and maps it to its own name, so `asset()` on it isn't a second error.
fn unreadable(errors: &mut Vec<Error>, map: &mut AssetMap, rel: &Path, src: &Path, e: io::Error) {
    errors.push(Error::new(src, e));
    map.insert(rel.to_path_buf(), rel.to_path_buf());
}

/// What happens to a build's large state once it is done with: freed, or left for the operating system to reclaim
/// when a process that is about to exit does.
#[derive(Clone, Copy)]
pub(crate) enum Teardown {
    Drop,
    Leave,
}

impl Teardown {
    pub(crate) fn finish<T>(self, state: T) {
        match self {
            Teardown::Drop => drop(state),
            Teardown::Leave => std::mem::forget(state),
        }
    }
}

#[cfg(test)]
thread_local! {
    /// How many pools of `jobs` threads this thread has started, for tests that a session keeps its threads.
    pub(crate) static POOLS_STARTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The threads every parallel step of one load and build runs on: reading sources, rendering, writing the output.
/// It is `jobs` threads, or rayon's global pool when `jobs` is `None`.
pub(crate) struct Pool {
    pool: Option<rayon::ThreadPool>,
    /// Why a pool of `jobs` threads couldn't start. The build then carries on with rayon's global pool, and fails
    /// with this error.
    error: Option<Error>,
}

impl Pool {
    pub(crate) fn new(jobs: Option<usize>) -> Self {
        let Some(n) = jobs else {
            return Self {
                pool: None,
                error: None,
            };
        };
        #[cfg(test)]
        POOLS_STARTED.with(|c| c.set(c.get() + 1));
        match rayon::ThreadPoolBuilder::new().num_threads(n).build() {
            Ok(pool) => Self {
                pool: Some(pool),
                error: None,
            },
            Err(e) => Self {
                pool: None,
                error: Some(Error::new(
                    "reuben.toml",
                    ErrorKind::Config(format!("can't start {n} build threads: {e}")),
                )),
            },
        }
    }

    /// Runs `f` on the pool, so every rayon call inside it uses the pool's threads.
    pub(crate) fn install<R: Send>(&self, f: impl FnOnce() -> R + Send) -> R {
        match &self.pool {
            Some(pool) => pool.install(f),
            None => f(),
        }
    }

    /// `errors`, with the pool's own error if it couldn't start, sorted.
    pub(crate) fn with_error(&self, mut errors: Vec<Error>) -> Vec<Error> {
        errors.extend(self.error.clone());
        Error::sort(&mut errors);
        errors
    }
}

/// The thread of each unit of parallel work, keyed by the file it was for, and the size of the pool it ran in.
#[cfg(test)]
pub(crate) static WORK_THREADS: std::sync::Mutex<Vec<(PathBuf, std::thread::ThreadId, usize)>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(test)]
pub(crate) fn record_work_thread(path: &Path) {
    WORK_THREADS.lock().unwrap().push((
        path.to_path_buf(),
        std::thread::current().id(),
        rayon::current_num_threads(),
    ));
}

/// The root of every folder walk, for tests that count them.
#[cfg(test)]
pub(crate) static WALKS: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// Every sidecar path the filesystem was asked about, for tests that count them.
#[cfg(test)]
static SIDECAR_PROBES: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// What a walk saw, so a page's sidecar can be found without asking the filesystem about every page.
///
/// A sidecar the walk listed under its exact name is a file. Otherwise the filesystem may still resolve one: through
/// a symlink, or, on a case- or normalization-insensitive filesystem, under another spelling (`x.RHAI` for `x.md`).
/// Only those cases are asked about, so the answer is always the one `is_file()` would give.
#[derive(Default)]
struct Listing {
    /// Every regular file.
    files: HashSet<PathBuf>,
    /// Every regular file with an ASCII name and a `rhai` extension in any case, with its name lowercased.
    rhai_lower: HashSet<PathBuf>,
    /// Folders the walk can't vouch for: they hold a symlink, a file with a non-ASCII name, or something unreadable.
    ask: HashSet<PathBuf>,
    /// The site root and its `ignore`, so a probe never finds a sidecar the walk passed over.
    ignore: Option<(PathBuf, Ignore)>,
    /// Every folder below the walk's top that it entered, relative to that top.
    dirs: BTreeSet<PathBuf>,
}

impl Listing {
    /// The sibling `<stem>.rhai` of `path`, if it is a file.
    fn sidecar(&self, path: &Path) -> Option<PathBuf> {
        let candidate = path.with_extension("rhai");
        if self.files.contains(&candidate) {
            return Some(candidate);
        }
        let (Some(dir), Some(name)) = (candidate.parent(), candidate.file_name()) else {
            return None;
        };
        let ask = self.ask.contains(dir)
            || !name.is_ascii()
            || self
                .rhai_lower
                .contains(&dir.join(name.to_ascii_lowercase()));
        if self
            .ignore
            .as_ref()
            .is_some_and(|(root, ignore)| ignore.ignores_at(root, &candidate).is_some())
        {
            return None;
        }
        #[cfg(test)]
        if ask {
            SIDECAR_PROBES.lock().unwrap().push(candidate.clone());
        }
        (ask && candidate.is_file()).then_some(candidate)
    }
}

/// A hash of every path of a [`walk`], so a later load can tell whether its walk found the same files.
fn walk_print(walked: &[(PathBuf, PathBuf)]) -> u64 {
    let mut hasher = xxhash_rust::xxh3::Xxh3::new();
    for (path, _) in walked {
        hasher.update(path.as_os_str().as_encoded_bytes());
        hasher.update(&[0]);
    }
    hasher.digest()
}

/// Every file under `dir`, sorted, as (full path, path relative to `dir`), and the listing of what was seen. A
/// file or folder `ignore` matches, relative to `root`, is passed over, and so is all of a matched folder.
fn walk(
    dir: &Path,
    root: &Path,
    ignore: &Ignore,
    errors: &mut Vec<Error>,
) -> (Vec<(PathBuf, PathBuf)>, Listing) {
    #[cfg(test)]
    WALKS.lock().unwrap().push(dir.to_path_buf());
    let mut files = Vec::new();
    let mut listing = Listing {
        ignore: Some((root.to_path_buf(), ignore.clone())),
        ..Listing::default()
    };
    if ignore.ignores_at(root, dir).is_some() {
        return (files, listing);
    }
    for entry in WalkDir::new(dir)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(ignore.keeps(root))
    {
        match entry {
            Ok(entry) if entry.file_type().is_file() => {
                let path = entry.into_path();
                if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
                    if !name.is_ascii() {
                        listing.ask.insert(parent.to_path_buf());
                    } else if path
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("rhai"))
                    {
                        listing
                            .rhai_lower
                            .insert(parent.join(name.to_ascii_lowercase()));
                    }
                }
                listing.files.insert(path.clone());
                let rel = path
                    .strip_prefix(dir)
                    .expect("walkdir yields paths under its root")
                    .to_path_buf();
                files.push((path, rel));
            }
            Ok(entry) if entry.file_type().is_dir() && entry.depth() > 0 => {
                if let Ok(rel) = entry.path().strip_prefix(dir) {
                    listing.dirs.insert(rel.to_path_buf());
                }
            }
            Ok(entry) if entry.file_type().is_symlink() => {
                if let Some(parent) = entry.path().parent() {
                    listing.ask.insert(parent.to_path_buf());
                }
            }
            Ok(_) => {}
            Err(e) => {
                let path = e.path().unwrap_or(dir).to_path_buf();
                // What the walk couldn't see may hold a sidecar.
                listing.ask.extend(path.parent().map(Path::to_path_buf));
                listing.ask.insert(path.clone());
                errors.push(Error::new(path, std::io::Error::from(e)));
            }
        }
    }
    (files, listing)
}

/// Why a page didn't load. `from_defaults` are failures in the merged front matter, which a broken `_dir.toml` can
/// cause; reading and parsing the file itself never depends on folder defaults, so `errors` are always reported.
struct LoadFailure {
    errors: Vec<Error>,
    from_defaults: Vec<Error>,
    /// The file's own front matter has a `generate` table.
    generator: bool,
    /// The page's taxonomy fields, checked beside its other problems.
    fields: Vec<crate::taxonomy::FailedField>,
    /// A path the file's `paginate` names in each term that isn't a term's list, reported once the terms are known.
    /// Boxed, as a failure is returned by value and few files have one.
    term_field: Option<Box<TermField>>,
}

impl From<Error> for LoadFailure {
    fn from(error: Error) -> Self {
        Self {
            errors: vec![error],
            from_defaults: Vec::new(),
            generator: false,
            fields: Vec::new(),
            term_field: None,
        }
    }
}

/// Each `_dir.toml` with a `scripts` list, and the files its good entries lead to through any link, whether or not
/// the list as a whole resolved.
pub(crate) type ScriptNames = Vec<(PathBuf, Vec<PathBuf>)>;

/// What [`ScriptsIn::resolve`] found.
struct ResolvedScripts {
    /// The lists with no bad entry, keyed by `_dir.toml`.
    lists: HashMap<PathBuf, Arc<[PathBuf]>>,
    /// The scripts that don't parse.
    failed: BTreeSet<PathBuf>,
    names: ScriptNames,
}

/// What resolving `scripts` lists needs: the walk of `content/`, the site's `ignore`, and the engine to parse each
/// script with.
struct ScriptsIn<'a> {
    root: &'a Path,
    content: &'a Path,
    listing: &'a Listing,
    ignore: &'a Ignore,
    engine: &'a ScriptEngine,
}

impl ScriptsIn<'_> {
    /// Each `_dir.toml`'s folder scripts, keyed by the file, and the scripts that don't parse. A list with a bad entry
    /// is reported on its `_dir.toml` and breaks its folder, so the pages beneath add no errors of their own. Its good
    /// entries are still parsed, and still count as named for the lists below it, so one bad entry hides no other
    /// error.
    fn resolve(
        &self,
        dirs: &DirDefaults,
        errors: &mut Vec<Error>,
        broken_dirs: &mut BTreeSet<PathBuf>,
    ) -> ResolvedScripts {
        let mut lists: HashMap<PathBuf, Arc<[PathBuf]>> = HashMap::new();
        // The scripts each list names, good or bad, as the files they resolve to, keyed by the `_dir.toml`.
        let mut named: HashMap<&Path, Vec<PathBuf>> = HashMap::new();
        let mut to_parse: BTreeSet<PathBuf> = BTreeSet::new();
        // Folders come outermost first, so every list above a folder is resolved before its own.
        for (rel_dir, values, file) in dirs.files() {
            let entries = dirs::scripts_in(values);
            if entries.is_empty() {
                continue;
            }
            let above: Vec<(&Path, &Vec<PathBuf>)> = dirs
                .layers_for(rel_dir)
                .into_iter()
                .filter(|(_, f)| *f != file)
                .filter_map(|(_, f)| named.get_key_value(f).map(|(k, v)| (*k, v)))
                .collect();
            let mut good: Vec<PathBuf> = Vec::new();
            let mut real: Vec<PathBuf> = Vec::new();
            let mut bad = Vec::new();
            for entry in entries {
                match self.script(rel_dir, entry) {
                    Err(message) => bad.push(message),
                    Ok((_, target)) if real.contains(&target) => {
                        bad.push(format!("`{entry}` is named twice, so it would run twice"));
                    }
                    Ok((path, target)) => {
                        if let Some((outer, _)) =
                            above.iter().find(|(_, list)| list.contains(&target))
                        {
                            bad.push(format!(
                                "`{entry}` is already a folder script of `{}`, so it would run twice for the pages here",
                                outer
                                    .strip_prefix(self.root)
                                    .unwrap_or(outer)
                                    .to_string_lossy()
                                    .replace('\\', "/")
                            ));
                        }
                        to_parse.insert(path.clone());
                        good.push(path);
                        real.push(target);
                    }
                }
            }
            named.insert(file, real);
            if bad.is_empty() {
                lists.insert(file.to_path_buf(), good.into());
            } else {
                broken_dirs.insert(rel_dir.to_path_buf());
                errors.extend(
                    bad.into_iter()
                        .map(|m| Error::new(file, ErrorKind::Config(format!("`scripts`: {m}")))),
                );
            }
        }
        let mut failed = BTreeSet::new();
        for script in to_parse {
            if let Err(e) = self.engine.check_script(&script) {
                errors.push(e);
                failed.insert(script);
            }
        }
        let mut names: ScriptNames = named
            .into_iter()
            .map(|(file, real)| (file.to_path_buf(), real))
            .collect();
        names.sort();
        ResolvedScripts {
            lists,
            failed,
            names,
        }
    }

    /// The script `entry` of the `_dir.toml` in `rel_dir` names, and the file it resolves to through any link, or why
    /// it can't be one.
    fn script(&self, rel_dir: &Path, entry: &str) -> Result<(PathBuf, PathBuf), String> {
        if entry.contains('\\') {
            return Err(format!("`{entry}` holds `\\`; separate folders with `/`"));
        }
        let Some(rel) = confined(&rel_dir.join(entry)) else {
            return Err(format!(
                "`{entry}` leads outside content/; folder scripts live under content/"
            ));
        };
        let path = self.content.join(&rel);
        let shown = Path::new("content").join(&rel);
        if let Some(glob) = self.ignore.ignores_at(self.root, &path) {
            return Err(format!(
                "`{entry}` is `{}`, which is ignored by `ignore` (`{glob}`), so the build never reads it",
                shown.display()
            ));
        }
        if !path.is_symlink() {
            if !self.listing.files.contains(&path) {
                return Err(format!(
                    "`{entry}` isn't a file: there's no `{}`",
                    shown.display()
                ));
            }
            return Ok((path.clone(), real_path(&path)));
        }
        let outside = || {
            format!(
                "`{entry}` is a link to a file outside content/, or to none; folder scripts live under content/"
            )
        };
        let (Ok(target), Ok(content)) = (fs::canonicalize(&path), fs::canonicalize(self.content))
        else {
            return Err(outside());
        };
        let Ok(target_rel) = target.strip_prefix(&content) else {
            return Err(outside());
        };
        if !target.is_file() {
            return Err(outside());
        }
        let target_shown = Path::new("content").join(target_rel);
        if let Some(glob) = self
            .ignore
            .ignores_at(self.root, &self.content.join(target_rel))
        {
            return Err(format!(
                "`{entry}` is a link to `{}`, which is ignored by `ignore` (`{glob}`), so the build never reads it",
                target_shown.display()
            ));
        }
        Ok((path, target))
    }
}

/// Reports each folder script that is also the sidecar of a page in `pages`, on the `_dir.toml` that names it, and
/// breaks that folder. Only a load can tell which files are sidecars: one beside an asset isn't. Every good entry
/// counts, in a list with a bad one too, so one error hides no other.
fn sidecar_scripts(
    pages: &[Page],
    script_names: &ScriptNames,
    content: &Path,
    errors: &mut Vec<Error>,
    broken_dirs: &mut BTreeSet<PathBuf>,
) {
    if script_names.is_empty() {
        return;
    }
    let sidecars: HashMap<PathBuf, &Page> = pages
        .iter()
        .filter_map(|p| Some((real_path(p.sidecar.as_deref()?), p)))
        .collect();
    if sidecars.is_empty() {
        return;
    }
    // In file order already.
    for (file, scripts) in script_names {
        for script in scripts {
            let Some(page) = sidecars.get(script) else {
                continue;
            };
            let shown = |p: &Path| Path::new("content").join(p.strip_prefix(content).unwrap_or(p));
            errors.push(Error::new(
                file,
                ErrorKind::Config(format!(
                    "`scripts`: `{}` is the sidecar of `{}`; a folder script can't also be a page's sidecar, so rename it",
                    // The page's own sidecar is the same file, named as the site walk found it.
                    shown(page.sidecar.as_deref().unwrap_or(script)).display(),
                    Path::new("content").join(&page.rel).display()
                )),
            ));
            let dir = file.parent().and_then(|d| d.strip_prefix(content).ok());
            broken_dirs.insert(dir.unwrap_or(Path::new("")).to_path_buf());
        }
    }
}

/// `rel`, a path under `content/`, with `.` and `..` resolved, or `None` if it leads outside or is absolute.
fn confined(rel: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for component in rel.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::Normal(part) => out.push(part),
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(out)
}

/// The file `path` names once every link is followed, or `path` itself if that can't be found.
pub(crate) fn real_path(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// What pages load with besides their own file: the `_dir.toml` files over them and the modules those bind.
struct Folders<'a> {
    /// `None` under `static/`, whose pages get no folder defaults.
    dirs: Option<&'a DirDefaults>,
    /// The bindings of each `_dir.toml` that binds any, keyed by the file, so a page beneath it doesn't resolve its
    /// names again and a bad entry is reported once rather than once per page.
    dir_sets: HashMap<PathBuf, ModuleSet>,
    /// The modules named by the good entries of `modules` lists that also had a bad one. No page binds them, but
    /// they're compiled with the rest, so a broken one is reported in the same run as the bad entry.
    stray: Mutex<BTreeSet<PathBuf>>,
    registry: &'a ModuleRegistry,
    /// The folder scripts each `_dir.toml` names, keyed by the file, when every entry is good.
    dir_scripts: HashMap<PathBuf, Arc<[PathBuf]>>,
    /// Every page's list in one folder is one `Arc`, worked out the first time a page there asks.
    scripts_by_dir: Mutex<HashMap<PathBuf, Arc<[PathBuf]>>>,
    /// Folder scripts that don't parse, each reported once.
    failed_scripts: BTreeSet<PathBuf>,
    /// Every `_dir.toml`'s `scripts`, as the files they lead to, bad lists too.
    script_names: ScriptNames,
}

impl<'a> Folders<'a> {
    /// A folder whose `_dir.toml` has a bad `modules` entry joins `broken_dirs`: its pages would only fail on calls
    /// into the module that entry meant.
    fn content(
        dirs: &'a DirDefaults,
        registry: &'a ModuleRegistry,
        scripts: &ScriptsIn,
        errors: &mut Vec<Error>,
        broken_dirs: &mut BTreeSet<PathBuf>,
    ) -> Self {
        let mut dir_sets = HashMap::new();
        let mut stray = BTreeSet::new();
        for (rel_dir, values, file) in dirs.files() {
            if !values.contains_key(bindings::KEY) {
                continue;
            }
            let (set, mut e) = bindings::module_set(&[(values, file)], None, file, registry);
            if e.is_empty() {
                dir_sets.insert(file.to_path_buf(), set);
            } else {
                errors.append(&mut e);
                broken_dirs.insert(rel_dir.to_path_buf());
                stray.extend(set.iter().map(|b| b.key.clone()));
            }
        }
        let ResolvedScripts {
            lists: dir_scripts,
            failed: failed_scripts,
            names: script_names,
        } = scripts.resolve(dirs, errors, broken_dirs);
        Self {
            dirs: Some(dirs),
            dir_sets,
            stray: Mutex::new(stray),
            registry,
            dir_scripts,
            scripts_by_dir: Mutex::default(),
            failed_scripts,
            script_names,
        }
    }

    fn static_dir(registry: &'a ModuleRegistry) -> Self {
        Self {
            dirs: None,
            dir_sets: HashMap::new(),
            stray: Mutex::default(),
            registry,
            dir_scripts: HashMap::new(),
            scripts_by_dir: Mutex::default(),
            failed_scripts: BTreeSet::new(),
            script_names: Vec::new(),
        }
    }

    /// The folder scripts of a page directly in `rel_dir`, outermost `_dir.toml` first; none under `static/`.
    fn scripts_for(&self, rel_dir: &Path) -> Arc<[PathBuf]> {
        let Some(dirs) = self.dirs else {
            return Arc::default();
        };
        let mut cache = self
            .scripts_by_dir
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache
            .entry(rel_dir.to_path_buf())
            .or_insert_with(|| {
                dirs.layers_for(rel_dir)
                    .iter()
                    .filter_map(|(_, file)| self.dir_scripts.get(*file))
                    .flat_map(|list| list.iter().cloned())
                    .collect()
            })
            .clone()
    }

    /// The modules of a page from `source`, beneath the `_dir.toml` files of `layers` (outermost first), whose own
    /// front matter `modules` value is `own`.
    fn bind(
        &self,
        layers: &[(&serde_json::Map<String, serde_json::Value>, &Path)],
        own: Option<&serde_json::Value>,
        source: &Path,
    ) -> Result<ModuleSet, Vec<Error>> {
        let mut set = ModuleSet::default();
        for (_, file) in layers {
            if let Some(dir_set) = self.dir_sets.get(*file) {
                set.extend(dir_set);
            }
        }
        if own.is_some() {
            let (own_set, errors) = bindings::module_set(&[], own, source, self.registry);
            if !errors.is_empty() {
                self.stray
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .extend(own_set.iter().map(|b| b.key.clone()));
                return Err(errors);
            }
            set.extend(&own_set);
        }
        Ok(set)
    }

    /// Whether `page`, as an earlier load gave it, binds the modules it would if it were read again now. Only its own
    /// `modules` list is resolved again: the caller has checked that its `_dir.toml` files and their bindings are
    /// as they were. A name resolves by looking for files, so one can resolve to another module, or to none, once a
    /// module file comes or goes, though no file the page was loaded from changed.
    fn binds_as_before(&self, page: &Page) -> bool {
        let Some(own) = page.own_modules.as_deref() else {
            return true;
        };
        let rel_dir = page.rel.parent().unwrap_or(Path::new(""));
        let layers = self.dirs.map_or_else(Vec::new, |d| d.layers_for(rel_dir));
        let mut set = ModuleSet::default();
        for (_, file) in &layers {
            if let Some(dir_set) = self.dir_sets.get(*file) {
                set.extend(dir_set);
            }
        }
        let (own_set, errors) = bindings::module_set(&[], Some(own), &page.source, self.registry);
        set.extend(&own_set);
        errors.is_empty() && set == page.modules
    }

    /// Compiles every module bound anywhere, each once. Modules already reported failing (`reported`) aren't
    /// reported again.
    fn compile(
        &self,
        pages: &[Page],
        engine: &ScriptEngine,
        reported: &HashSet<PathBuf>,
    ) -> Vec<Error> {
        let stray = self
            .stray
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let keys: BTreeSet<&Path> = self
            .dir_sets
            .values()
            .chain(pages.iter().map(|p| &p.modules))
            .flat_map(ModuleSet::iter)
            .map(|b| b.key.as_path())
            .chain(stray.iter().map(PathBuf::as_path))
            .collect();
        keys.into_iter()
            .filter_map(|key| engine.compile_module(key).err())
            .filter(|e| !reported.contains(&e.path))
            .collect()
    }
}

/// What a page's address takes from the config, beside the page itself.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Routing<'a> {
    pub trailing_slash: bool,
    /// The `slugs` of a declared `categories` taxonomy, which `:categories` then follows.
    pub category_slugs: Option<&'a BTreeMap<String, String>>,
    /// The declared taxonomies, whose fields a page that fails to load still has checked.
    pub taxonomies: &'a BTreeMap<String, crate::config::TaxonomyConfig>,
}

impl<'a> Routing<'a> {
    pub(crate) fn of(config: &'a Config) -> Self {
        Routing {
            trailing_slash: config.trailing_slash,
            category_slugs: config.taxonomies.get("categories").map(|t| &t.slugs),
            taxonomies: &config.taxonomies,
        }
    }
}

/// The taxonomy fields of a page that failed to load, with the file that sets each, from its front matter over its
/// folder defaults.
fn taxonomy_fields(
    path: &Path,
    rel_dir: &Path,
    own: &serde_json::Map<String, serde_json::Value>,
    dirs: Option<&DirDefaults>,
    routing: Routing<'_>,
) -> Vec<crate::taxonomy::FailedField> {
    if routing.taxonomies.is_empty() {
        return Vec::new();
    }
    let mut merged = dirs.map_or_else(Default::default, |d| d.defaults_for(rel_dir));
    merged.merge(own.clone(), path);
    routing
        .taxonomies
        .keys()
        .filter_map(|name| {
            let value = merged.value.get(name)?.clone();
            let set_by = crate::taxonomy::source_of(&merged.sources, name).unwrap_or(path);
            Some(crate::taxonomy::FailedField {
                name: name.clone(),
                value,
                set_by: set_by.to_path_buf(),
                page: true,
            })
        })
        .collect()
}

/// Reads a content or static file. Markdown always becomes a page; other files do only if they start with front
/// matter, and `Ok(None)` means the file is not a template.
fn load_template(
    path: &Path,
    rel: &Path,
    folders: &Folders,
    listing: &Listing,
    rules: RuleSet,
    routing: Routing<'_>,
) -> Result<Option<Page>, LoadFailure> {
    let io = |e: std::io::Error| Error::new(path, e);
    // Most static files are binary, so read just enough to rule them out before loading the rest.
    let mut file = fs::File::open(path).map_err(io)?;
    let mut head = [0u8; 8];
    let n = file.read(&mut head).map_err(io)?;
    let start = head[..n]
        .strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(&head[..n]);
    if !(start.starts_with(b"---") || start.starts_with(b"+++")) {
        return Ok(None);
    }
    let mut bytes = head[..n].to_vec();
    file.read_to_end(&mut bytes).map_err(io)?;
    if !template::starts_with_front_matter(&bytes) {
        return Ok(None);
    }
    let kind = PageKind::Template {
        escape: template::escape_for(rel),
    };
    load_page_from(path, rel, bytes, folders, listing, kind, rules, routing).map(Some)
}

fn load_page(
    path: &Path,
    rel: &Path,
    folders: &Folders,
    listing: &Listing,
    kind: PageKind,
    rules: RuleSet,
    routing: Routing<'_>,
) -> Result<Page, LoadFailure> {
    let bytes = fs::read(path).map_err(|e| Error::new(path, e))?;
    load_page_from(path, rel, bytes, folders, listing, kind, rules, routing)
}

/// `rules` are the rules the config leaves on; the page's merged `a11y.disable` switches more off.
/// `listing` is the walk that found `path`, for finding its sidecar.
#[allow(clippy::too_many_arguments)]
fn load_page_from(
    path: &Path,
    rel: &Path,
    bytes: Vec<u8>,
    folders: &Folders,
    listing: &Listing,
    kind: PageKind,
    rules: RuleSet,
    routing: Routing<'_>,
) -> Result<Page, LoadFailure> {
    let src = String::from_utf8(bytes).map_err(|_| Error::new(path, ErrorKind::NotUtf8))?;
    let mut raw = frontmatter::parse_raw(&src).map_err(|e| Error::new(path, e))?;
    let own_modules = raw.value.remove(bindings::KEY);
    let generator = raw
        .value
        .get("generate")
        .is_some_and(serde_json::Value::is_object);
    // Reported with the page's other problems, which still go through.
    let own_scripts = raw.value.contains_key(dirs::SCRIPTS_KEY).then(|| {
        Error::new(
            path,
            ErrorKind::Config(
                "`scripts` names folder scripts, so it can only be set in a `_dir.toml`; rename a field of your own that uses the name"
                    .to_string(),
            ),
        )
    });
    let rel_dir = rel.parent().unwrap_or(Path::new(""));
    let dirs = folders.dirs;
    let mut layers = dirs.map_or_else(Vec::new, |d| d.layers_for(rel_dir));
    let modules = folders.bind(&layers, own_modules.as_ref(), path);
    layers.push((&raw.value, path));
    let rules = page_rules(rules, &layers);
    let routed = route_page(kind, path, rel, &raw.value, dirs, routing);
    let (routed, rules, modules) = match (routed, rules, modules, own_scripts) {
        (Ok(routed), Ok(rules), Ok(modules), None) => (routed, rules, modules),
        (routed, rules, modules, own_scripts) => {
            let mut errors: Vec<Error> = own_scripts.into_iter().collect();
            errors.extend(rules.err().unwrap_or_default());
            errors.extend(modules.err().unwrap_or_default());
            let from_defaults = match routed {
                Err(RouteFailure::FrontMatter(front_matter, generate)) => {
                    // The `generate` table is the file's own, so its problems don't depend on folder defaults.
                    errors.extend(generate);
                    front_matter
                }
                Err(RouteFailure::Place(placed)) => {
                    errors.extend(placed);
                    Vec::new()
                }
                Ok(_) => Vec::new(),
            };
            return Err(LoadFailure {
                errors,
                from_defaults,
                generator,
                fields: taxonomy_fields(path, rel_dir, &raw.value, dirs, routing),
                term_field: TermField::of(path, &raw.value).map(Box::new),
            });
        }
    };
    let Routed {
        front_matter,
        sources,
        generator,
        paginate,
        placed:
            Placed {
                route,
                slug,
                dated,
                redirects,
            },
    } = routed;
    let sidecar = listing.sidecar(path);
    let scripts = folders.scripts_for(rel_dir);
    Ok(Page {
        kind,
        from_static: dirs.is_none(),
        source: path.to_path_buf(),
        body: raw.body.into(),
        body_line: raw.body_line,
        rel: rel.to_path_buf(),
        sidecar,
        scripts,
        front_matter,
        route,
        slug,
        dated,
        redirects,
        front_matter_sources: Arc::new(sources),
        draft_excluded: false,
        memberships: Default::default(),
        pre_block: None,
        modules,
        own_modules: own_modules.map(Box::new),
        rules,
        instance: None,
        generator,
        paginate,
        pager: None,
        terms: None,
    })
}

/// A page's typed front matter, where each value came from, and where it is placed.
pub(crate) struct Routed {
    pub front_matter: FrontMatter,
    pub sources: BTreeMap<String, PathBuf>,
    pub placed: Placed,
    /// The page's `generate` table, when it has one.
    pub generator: Option<Arc<GenerateSpec>>,
    /// The page's `paginate` table, when it has one.
    pub paginate: Option<Arc<PaginateSpec>>,
}

/// Why a page couldn't be routed: its merged front matter doesn't type, with any problems with the file's own
/// `generate` and `paginate` tables, or placing it failed.
pub(crate) enum RouteFailure {
    FrontMatter(Vec<Error>, Vec<Error>),
    Place(Vec<Error>),
}

/// Merges a page's own front matter `own` (without `modules`) over the folder defaults `dirs` gives for its folder,
/// types it, and places it, as a build does for the file at `path`, `content/<rel>` (or `static/<rel>` with no
/// `dirs`). `reuben mv` calls it with a path the page doesn't have yet.
pub(crate) fn route_page(
    kind: PageKind,
    path: &Path,
    rel: &Path,
    own: &serde_json::Map<String, serde_json::Value>,
    dirs: Option<&DirDefaults>,
    routing: Routing<'_>,
) -> Result<Routed, RouteFailure> {
    let rel_dir = rel.parent().unwrap_or(Path::new(""));
    let mut merged = dirs.map_or_else(Default::default, |d| d.defaults_for(rel_dir));
    merged.merge(own.clone(), path);
    // Only Markdown pages need a title; any other template is named after its file.
    let untitled = match merged.value.get("title") {
        None | Some(serde_json::Value::Null) => true,
        Some(serde_json::Value::String(t)) => t.trim().is_empty(),
        Some(_) => false,
    };
    if matches!(kind, PageKind::Template { .. }) && untitled {
        let name = rel
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        merged.value.insert("title".into(), name.into());
    }
    // `aliases` can only be the page's own, as a `_dir.toml` can't set them.
    let own_aliases = own.get("aliases");
    // Cloned rather than removed, which would reorder the page's other fields.
    let prev_address = merged.value.get("prev_address").cloned();
    // Only the page's own, as a `_dir.toml` can't set it.
    let generate = own
        .get("generate")
        .map(|table| check_generator(kind, path, rel, own, table));
    let paginate = own
        .get("paginate")
        .map(|table| check_paginate(kind, path, rel, own.get("generate"), table));
    // Reported once the terms it fails on are known, and the file makes no pages meanwhile.
    let term_field = own
        .get("paginate")
        .and_then(|table| term_field(own.get("generate"), table))
        .is_some();
    // Whether the `paginate` table of a page that may have one leaves pages 2 onwards to follow page 1, read from the
    // table as written so a table that doesn't type still has it checked.
    let follows_page_one = matches!(kind, PageKind::Markdown)
        && rel != Path::new("404.md")
        && own
            .get("paginate")
            .and_then(serde_json::Value::as_object)
            .is_some_and(|table| table.get("address").is_none_or(serde_json::Value::is_null));
    // The tables' problems, and a `terms` the page sets, which are reported whatever else fails.
    let mut table_errors = Vec::new();
    // Only the page's own, as a `_dir.toml` can't set it.
    if own.contains_key("terms") {
        table_errors.push(Error::new(
            path,
            ErrorKind::Taxonomy(
                "`terms` is the page's terms, which Reuben gives as `page.terms`; rename a field of your own that uses the name"
                    .to_string(),
            ),
        ));
    }
    let generate =
        generate.map(|checked| checked.map_err(|errors| table_errors.extend(errors)).ok());
    let paginate =
        paginate.and_then(|checked| checked.map_err(|errors| table_errors.extend(errors)).ok());
    let mut front_matter = match frontmatter::from_value_all(merged.value) {
        Ok(front_matter) => front_matter,
        Err(errors) => {
            return Err(RouteFailure::FrontMatter(
                errors.into_iter().map(|e| Error::new(path, e)).collect(),
                table_errors,
            ));
        }
    };
    let mut sources = merged.sources;
    let (placed, generator) = match generate {
        None => {
            let placed = place(
                kind,
                path,
                rel,
                &mut front_matter,
                &mut sources,
                RedirectFields {
                    aliases: own_aliases,
                    prev_address: prev_address.as_ref(),
                },
                routing,
            )
            .map_err(|mut errors| {
                errors.append(&mut table_errors);
                RouteFailure::Place(errors)
            })?;
            if follows_page_one {
                check_paged_url(path, &placed.route, &mut table_errors);
            }
            (placed, None)
        }
        Some(Some(spec)) if table_errors.is_empty() && !term_field => {
            let placed = place_generator(path, rel, &mut front_matter, &mut sources);
            (placed, Some(Arc::new(spec)))
        }
        Some(_) => return Err(RouteFailure::Place(table_errors)),
    };
    if !table_errors.is_empty() {
        return Err(RouteFailure::Place(table_errors));
    }
    Ok(Routed {
        front_matter,
        sources,
        placed,
        generator,
        paginate: paginate.map(Arc::new),
    })
}

/// Where a page is written, the slug it shows, whether its date prefix moved it from its 0.6 URL, and the addresses
/// that redirect to it.
pub(crate) struct Placed {
    pub route: Route,
    pub slug: String,
    pub dated: bool,
    pub redirects: Option<Box<PageRedirects>>,
}

/// A page's redirect fields, read before its front matter is typed: its own `aliases`, and the `prev_address` in
/// effect for it, whose file is in the page's sources.
struct RedirectFields<'a> {
    aliases: Option<&'a serde_json::Value>,
    prev_address: Option<&'a serde_json::Value>,
}

/// Routes a page by its `address`, `slug` and date prefix, and reads the addresses that redirect to it. A date prefix
/// fills in a missing `date`, and the page is recorded as its source. Every problem with the slug, address, `aliases`
/// or `prev_address` is returned; a `prev_address` that can't give this page an address is noted, not an error.
fn place(
    kind: PageKind,
    path: &Path,
    rel: &Path,
    fm: &mut FrontMatter,
    sources: &mut BTreeMap<String, PathBuf>,
    asked: RedirectFields,
    routing: Routing<'_>,
) -> Result<Placed, Vec<Error>> {
    let trailing_slash = routing.trailing_slash;
    let fail = |message: String| Error::new(path, ErrorKind::Address(message));
    let address_from = fm
        .address
        .as_ref()
        .and_then(|_| sources.get("address"))
        .cloned();
    let own_address = address_from.as_deref() == Some(path);
    let stem = rel
        .file_stem()
        .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
    let is_template = matches!(kind, PageKind::Template { .. });
    let is_index = !is_template && stem == "index";
    let is_404 = !is_template && rel == Path::new("404.md");

    let mut errors = Vec::new();
    // Only a page a browser shows can be redirected to.
    let html_page = !is_template || rel.extension().is_some_and(|e| e == "html");
    let aliases: Box<[Box<str>]> = match asked.aliases {
        Some(_) if !html_page => {
            let name = rel.file_name().unwrap_or_default().to_string_lossy();
            errors.push(fail(format!(
                "`aliases` apply to Markdown pages and `.html` templates, so `{name}` can't set them"
            )));
            Box::default()
        }
        value => read_aliases(value).unwrap_or_else(|messages| {
            errors.extend(messages.into_iter().map(fail));
            Box::default()
        }),
    };
    // `prev_address` follows `address`: an `index.md` honours only its own, and templates and `404.md` ignore an
    // inherited one and can't set their own.
    let prev_from = asked
        .prev_address
        .and_then(|_| sources.get("prev_address"))
        .cloned();
    let own_prev = prev_from.as_deref() == Some(path);
    let prev_pattern = match (asked.prev_address, prev_from.as_deref()) {
        (Some(_), Some(_)) if own_prev && (is_template || is_404) => {
            errors.push(fail(if is_404 {
                "`404.md` is always served at `/404.html`, so it can't set `prev_address`"
                    .to_string()
            } else {
                "`prev_address` applies to Markdown pages only; a template keeps its path"
                    .to_string()
            }));
            None
        }
        (Some(_), Some(_)) if !own_prev && (is_template || is_404 || is_index) => None,
        (None | Some(serde_json::Value::Null), _) | (_, None) => None,
        (Some(serde_json::Value::String(written)), Some(from)) => match Pattern::parse(written) {
            Ok(pattern) => Some((pattern, written.as_str(), from)),
            Err(e) if own_prev => {
                errors.push(fail(e));
                None
            }
            Err(e) => {
                errors.push(fail(format!(
                    "{e} (the `prev_address` `{written}` is set in {})",
                    from.display()
                )));
                None
            }
        },
        (Some(_), Some(_)) => {
            errors.push(fail("`prev_address` must be a string".to_string()));
            None
        }
    };

    if is_template || is_404 {
        if own_address {
            errors.push(fail(if is_404 {
                "`404.md` is always served at `/404.html`, so it can't set `address`".to_string()
            } else {
                "`address` applies to Markdown pages only; a template keeps its path".to_string()
            }));
        }
        if let Some(e) = fm.slug.as_deref().and_then(|s| check_slug(s).err()) {
            errors.push(fail(e));
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        let route = if is_404 {
            route_for_page(rel, trailing_slash)
        } else {
            route_for_template(rel, trailing_slash)
        };
        let slug = fm
            .slug
            .as_deref()
            .map_or_else(|| last_segment(&route.url), str::to_string);
        return Ok(Placed {
            route,
            slug,
            dated: false,
            redirects: page_redirects(aliases, Box::default(), Box::default()),
        });
    }

    // Past the templates above, so `is_index` is just the stem's.
    let (prefix, filename) = page_stem(&stem);
    let filename = filename.to_string();
    if let Some(date) = prefix
        && fm.date.is_none()
    {
        fm.date = Some(date.to_string());
        sources.insert("date".into(), path.to_path_buf());
    }
    let slug = match (&fm.slug, is_index) {
        (Some(s), _) => s.to_string(),
        (None, true) => rel
            .parent()
            .and_then(Path::file_name)
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
        (None, false) => filename.clone(),
    };
    // The root `index.md` has no folder name to take, which is its 0.6 slug.
    if (fm.slug.is_some() || !is_index)
        && let Err(e) = check_slug(&slug)
    {
        errors.push(fail(e));
        return Err(errors);
    }
    if is_index && own_address && rel == Path::new("index.md") {
        errors.push(fail(
            "the home page is always served at `/`, so it can't set `address`".to_string(),
        ));
        return Err(errors);
    }
    let facts = Facts {
        slug: &slug,
        filename: &filename,
        title: &fm.title,
        date: fm.date.as_deref(),
        rel_dir: rel.parent().unwrap_or(Path::new("")),
        categories: fm
            .extra
            .get("categories")
            .map(|value| match routing.category_slugs {
                Some(slugs) => Categories::Taxonomy(value, slugs),
                None => Categories::Field(value),
            }),
        number: None,
    };
    let address = address_from
        .as_deref()
        .filter(|_| !is_index || own_address)
        .zip(fm.address.as_deref());
    let route = match address {
        Some((from, written)) => {
            let expanded = Pattern::parse(written).and_then(|p| p.expand(&facts));
            match expanded {
                Ok(a) => route_for_address(&a),
                Err(e) => {
                    errors.push(fail(if from == path {
                        e
                    } else {
                        format!("{e} (the address `{written}` is set in {})", from.display())
                    }));
                    return Err(errors);
                }
            }
        }
        None if slug == stem || is_index => route_for_page(rel, trailing_slash),
        None => route_with_slug(rel, &slug, trailing_slash),
    };
    // A page with neither keeps its 0.6 path unchecked.
    let moved = address.is_some() || fm.slug.is_some();
    if moved && let Err(e) = check_file_names(&route.file) {
        errors.push(fail(e));
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let (prev, prev_unknown) = match prev_pattern {
        None => (None, None),
        Some((pattern, written, from)) => {
            let prev = pattern.expand(&facts).and_then(|a| {
                let file = route_for_address(&a).file;
                check_file_names(&file).map(|()| (a, file))
            });
            match prev {
                // Only the exact file is dropped quietly; a variant of it in case or trailing dots is kept, gets
                // no redirect from `redirects::collect`, and is named by a warning.
                Ok((_, file)) if file == route.file => (None, None),
                Ok((a, _)) => (Some(a.into_boxed_str()), None),
                Err(e) => {
                    // Named from the site root, as the warning it becomes names the page: `prev_address` is only
                    // honoured on Markdown pages, which sit at `<root>/content/<rel>`.
                    let set_in = if own_prev {
                        String::new()
                    } else {
                        let root = path.ancestors().nth(rel.components().count() + 1);
                        let from = root.and_then(|r| from.strip_prefix(r).ok()).unwrap_or(from);
                        format!(" (set in {})", from.to_string_lossy().replace('\\', "/"))
                    };
                    // The expansion's reason names "the address", which here is the `prev_address` pattern.
                    let e = e.replacen("the address ", "the pattern ", 1);
                    let why = format!("`prev_address` `{written}`{set_in}: {e}");
                    (None, Some(why.into_boxed_str()))
                }
            }
        }
    };
    let dated = prefix.is_some() && fm.slug.is_none() && address.is_none();
    Ok(Placed {
        route,
        slug,
        dated,
        redirects: page_redirects(
            aliases,
            prev.into_iter().collect(),
            prev_unknown.into_iter().collect(),
        ),
    })
}

/// Checks a file whose own front matter has a `generate` table, `table` as written: the file is a pattern for pages,
/// not a page, so its own `address`, `slug`, `aliases` and `prev_address` are errors. Every problem with the file and
/// the table is returned. Only the file's own front matter is read, so its problems are found even when the merged
/// front matter doesn't type.
fn check_generator(
    kind: PageKind,
    path: &Path,
    rel: &Path,
    own: &serde_json::Map<String, serde_json::Value>,
    table: &serde_json::Value,
) -> Result<GenerateSpec, Vec<Error>> {
    let fail = |message: String| Error::new(path, ErrorKind::Generate(message));
    let mut errors = Vec::new();
    let stem = rel
        .file_stem()
        .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
    if matches!(kind, PageKind::Template { .. }) {
        errors.push(fail(
            "`generate` applies to Markdown pages only; a template is one file".to_string(),
        ));
    } else if stem == "index" {
        errors.push(fail(
            "`generate` can't be set on an `index.md`: a folder's landing page is one page"
                .to_string(),
        ));
    } else if rel == Path::new("404.md") {
        errors.push(fail(
            "`404.md` is the one not-found page, so it can't set `generate`".to_string(),
        ));
    }
    for (key, does, instead) in [
        (
            "address",
            "places",
            "; set `generate.address` for the pages it makes",
        ),
        (
            "slug",
            "names",
            "; set `generate.slug` to the item field that names each page",
        ),
        ("aliases", "redirect to", ""),
        (
            "prev_address",
            "redirects to",
            "; set `generate.prev_address` for the pages it makes",
        ),
    ] {
        if own.contains_key(key) {
            errors.push(fail(format!(
                "`{key}` {does} the file's own page, which a `generate` file doesn't have{instead}"
            )));
        }
    }
    let spec = match frontmatter::read_generate(table) {
        Ok(spec) => Some(spec),
        Err(e) => {
            errors.extend(e.into_iter().map(fail));
            None
        }
    };
    // Read from the table as written, so a table that doesn't type has these checked too.
    let text = |key: &str| table.get(key).and_then(serde_json::Value::as_str);
    let from = text("from").and_then(|f| frontmatter::Source::try_from(f.to_string()).ok());
    if let Some(from @ frontmatter::Source::Item(_)) = &from {
        errors.push(fail(format!(
            "`generate.from` can't be `{from}`: `item.<key>` names a list in each item, for a `paginate` table beside `generate`"
        )));
    }
    if let Some(frontmatter::Source::Taxonomy(name)) = &from {
        if table.get("slug").is_some() {
            errors.push(fail(format!(
                "`generate.slug` can't be set over `taxonomies.{name}`: each term's page has the term's slug, by which the term finds its page"
            )));
        }
        for key in ["title", "date"] {
            if let Some(field @ ("count" | "url" | "pages")) = text(key) {
                errors.push(fail(format!(
                    "`generate.{key}` names `{field}`, which a term has only once its page renders; it can name `name` or `slug`"
                )));
            }
        }
    }
    // A table that doesn't type still has its patterns checked, so each of its problems is reported in one run.
    let address = spec
        .as_ref()
        .map(|s| &*s.address)
        .or_else(|| table.get("address").and_then(serde_json::Value::as_str));
    let prev_address: Vec<&str> = match &spec {
        Some(spec) => spec.prev_address.iter().flatten().map(|p| &**p).collect(),
        None => match table.get("prev_address") {
            Some(serde_json::Value::String(one)) => vec![one.as_str()],
            Some(serde_json::Value::Array(items)) => {
                items.iter().filter_map(serde_json::Value::as_str).collect()
            }
            _ => Vec::new(),
        },
    };
    if let Some(written) = address {
        match Pattern::parse(written) {
            Ok(pattern) if pattern.uses_categories() => errors.push(fail(format!(
                "`generate.address` `{written}` uses `:categories`, which reads front matter an item doesn't have"
            ))),
            Ok(pattern) if !pattern.reads_item() => errors.push(fail(format!(
                "`generate.address` `{written}` has none of `:slug`, `:title`, `:year`, `:month` or `:day`, so every page would share it"
            ))),
            Ok(_) => {}
            Err(e) => errors.push(fail(format!("`generate.address`: {e}"))),
        }
    }
    // Each previous address is one page's, like the address itself, so it follows the same rules.
    for written in prev_address {
        match Pattern::parse(written) {
            Ok(pattern) if pattern.uses_categories() => errors.push(fail(format!(
                "`generate.prev_address` `{written}` uses `:categories`, which reads front matter an item doesn't have"
            ))),
            Ok(pattern) if !pattern.reads_item() => errors.push(fail(format!(
                "`generate.prev_address` `{written}` has none of `:slug`, `:title`, `:year`, `:month` or `:day`, so every page would redirect from it"
            ))),
            Ok(_) => {}
            Err(e) => errors.push(fail(format!("`generate.prev_address`: {e}"))),
        }
    }
    spec.filter(|_| errors.is_empty()).ok_or(errors)
}

/// Checks a file whose own front matter has a `paginate` table, `table` as written, beside its own `generate` table as
/// written, if it has one. The file's own page is page 1, so it must be a Markdown page that can be numbered; beside
/// `generate`, each item's page is page 1 instead, and `paginate` splits a list in each item. Every problem with the
/// file and the tables is returned, from the file's own front matter alone, as for [`check_generator`], so a `generate`
/// table that doesn't type still has its `from` and `address` read. Whether pages 2 onwards of a file without
/// `generate` have an address needs page 1's, which [`check_paged_url`] checks once the page is placed.
fn check_paginate(
    kind: PageKind,
    path: &Path,
    rel: &Path,
    generate: Option<&serde_json::Value>,
    table: &serde_json::Value,
) -> Result<PaginateSpec, Vec<Error>> {
    let fail = |message: String| Error::new(path, ErrorKind::Paginate(message));
    let mut errors = Vec::new();
    if matches!(kind, PageKind::Template { .. }) {
        errors.push(fail(
            "`paginate` applies to Markdown pages only; a template keeps its path".to_string(),
        ));
    } else if rel == Path::new("404.md") {
        errors.push(fail(
            "`404.md` is the one not-found page, so it can't set `paginate`".to_string(),
        ));
    }
    let spec = match frontmatter::read_paginate(table) {
        Ok(spec) => Some(spec),
        Err(e) => {
            errors.extend(e.into_iter().map(fail));
            None
        }
    };
    // Read from the tables as written, so a table that doesn't type has these checked too.
    let from = spec
        .as_ref()
        .map(|s| s.from.clone())
        .or_else(|| source_in(Some(table)));
    // The problems of a file with both tables; a pair over a taxonomy with none of them is still refused, as a term's
    // list is split only by a later build of Reuben.
    let mut pairing = Vec::new();
    let mut over_taxonomy = None;
    match (generate, &from) {
        (None, Some(from @ frontmatter::Source::Item(_))) => errors.push(fail(format!(
            "`paginate.from` `{from}` names a list in each item of `generate.from`, so it needs `generate` on the same file"
        ))),
        (None, _) => {}
        (Some(generate), from) => {
            if let Some(
                from @ (frontmatter::Source::Data(_)
                | frontmatter::Source::Collection(_)
                | frontmatter::Source::Taxonomy(_)),
            ) = from
            {
                pairing.push(fail(format!(
                    "beside `generate`, `paginate.from` must be `item.<key>`, a list in each item; `{from}` would split the same list on every item's page"
                )));
            }
            match source_in(Some(generate)) {
                Some(source @ frontmatter::Source::Collection(_)) => pairing.push(fail(format!(
                    "`paginate` can't be set beside `generate.from` `{source}`: a member's lists are its front matter, read only as it renders; pair it with a `data.` or `taxonomies.` source"
                ))),
                Some(source @ frontmatter::Source::Taxonomy(_)) => over_taxonomy = Some(source),
                _ => {}
            }
        }
    }
    let paired = generate.is_some();
    // A table that doesn't type still has its address checked, so each of its problems is reported in one run.
    let address = match &spec {
        Some(spec) => spec.address.as_deref(),
        None => table.get("address").and_then(serde_json::Value::as_str),
    };
    if let Some(written) = address {
        match Pattern::parse_paged(written) {
            Ok(pattern) if pattern.uses_categories() => errors.push(fail(format!(
                "`paginate.address` `{written}` can't use `:categories`"
            ))),
            Ok(pattern) => {
                if !pattern.uses_number() {
                    pairing.push(fail(format!(
                        "`paginate.address` `{written}` has no `:number`, so every numbered page would share it"
                    )));
                }
                if paired && !pattern.reads_item() {
                    pairing.push(fail(format!(
                        "`paginate.address` `{written}` has none of `:slug`, `:title`, `:year`, `:month` or `:day`, so every item's numbered pages would share it"
                    )));
                }
            }
            Err(e) => errors.push(fail(format!("`paginate.address`: {e}"))),
        }
    } else if table.get("address").is_none_or(serde_json::Value::is_null)
        && let Some(written) = generate
            .and_then(|g| g.get("address"))
            .and_then(serde_json::Value::as_str)
            .filter(|a| a.ends_with(".html"))
    {
        // Every item's page 1 is at an address from this one pattern, so each would end so.
        pairing.push(fail(format!(
            "each item's page is at `generate.address` `{written}`, which ends in `.html` and can't be followed by pages 2 onwards, so set `paginate.address` for them"
        )));
    }
    let deferred = term_field(generate, table).is_some();
    // The refusal goes to a pair over a taxonomy with none of the problems above and a `paginate.from` of `item.`,
    // whatever else is wrong with the file.
    if let Some(source) = over_taxonomy
        && pairing.is_empty()
        && !deferred
        && matches!(from, Some(frontmatter::Source::Item(_)))
    {
        errors.push(fail(format!(
            "`paginate` can't be set beside `generate.from` `{source}` in this build of Reuben; split a term's pages with a later one"
        )));
    }
    errors.append(&mut pairing);
    spec.filter(|_| errors.is_empty() && !deferred)
        .ok_or(errors)
}

/// The `from` of a `generate` or `paginate` table as written, when it names a list.
fn source_in(table: Option<&serde_json::Value>) -> Option<frontmatter::Source> {
    let from = table?.get("from")?.as_str()?;
    frontmatter::Source::try_from(from.to_string()).ok()
}

/// A file pairing `generate` over a taxonomy with a `paginate.from` that names a path other than a term's `pages`:
/// the taxonomy's name and the path, read from the tables as written. It fails on every term alike, so the load
/// reports it once on the file, naming the terms, once they are gathered.
fn term_field(
    generate: Option<&serde_json::Value>,
    paginate: &serde_json::Value,
) -> Option<(Box<str>, frontmatter::Source)> {
    let frontmatter::Source::Taxonomy(taxonomy) = source_in(generate)? else {
        return None;
    };
    match source_in(Some(paginate))? {
        frontmatter::Source::Item(keys) if *keys != [Box::from("pages")] => {
            Some((taxonomy, frontmatter::Source::Item(keys)))
        }
        _ => None,
    }
}

/// A file [`term_field`] found, with its path.
struct TermField {
    path: PathBuf,
    taxonomy: Box<str>,
    from: frontmatter::Source,
}

impl TermField {
    /// The file's own front matter `own`'s, if it has one.
    fn of(path: &Path, own: &serde_json::Map<String, serde_json::Value>) -> Option<Self> {
        let (taxonomy, from) = term_field(own.get("generate"), own.get("paginate")?)?;
        Some(Self {
            path: path.to_path_buf(),
            taxonomy,
            from,
        })
    }

    /// The error on the file, naming the terms of `taxonomies` it fails on, by slug; a taxonomy that isn't declared
    /// is a second error, as the file makes no pages to find it by.
    fn errors(self, taxonomies: &crate::taxonomy::Taxonomies) -> Vec<Error> {
        let fail = |kind| Error::new(&self.path, kind);
        let (terms, undeclared) = match taxonomies.terms(&self.taxonomy) {
            Ok(terms) => (terms, None),
            Err(message) => (&[][..], Some(fail(ErrorKind::Generate(message)))),
        };
        let quoted: Vec<String> = terms.iter().map(|t| format!("\"{}\"", t.slug)).collect();
        let on = match quoted.as_slice() {
            [] => String::new(),
            [one] => format!(" fails on the term {one}"),
            [rest @ .., last] => format!(" fails on the terms {} and {last}", rest.join(", ")),
        };
        let message = format!(
            "`paginate.from` `{}`{on}: a term's one list is `pages`, so use `item.pages`",
            self.from
        );
        undeclared
            .into_iter()
            .chain([fail(ErrorKind::Paginate(message))])
            .collect()
    }
}

/// Pages 2 onwards, which no `paginate.address` places, follow page 1's URL, which a URL ending in `.html` can't be
/// followed by.
fn check_paged_url(path: &Path, page_one: &Route, errors: &mut Vec<Error>) {
    if page_one.url.ends_with(".html") {
        errors.push(Error::new(
            path,
            ErrorKind::Paginate(format!(
                "page 1 is at `{}`, which pages 2 onwards can't follow, so set `paginate.address` for them",
                page_one.url
            )),
        ));
    }
}

/// Places a file checked by [`check_generator`]. It gets an empty route, as an inherited `address` or `prev_address`
/// doesn't apply to it. A date prefix still fills a missing `date`, which its pages fall back on.
fn place_generator(
    path: &Path,
    rel: &Path,
    fm: &mut FrontMatter,
    sources: &mut BTreeMap<String, PathBuf>,
) -> Placed {
    let stem = rel
        .file_stem()
        .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
    // Only an inherited one is left, which doesn't apply, and the pages made from the file are copied from it.
    fm.address = None;
    sources.remove("address");
    sources.remove("prev_address");
    let prefix = date_prefix(&stem);
    if let Some((date, _)) = prefix
        && fm.date.is_none()
    {
        fm.date = Some(date.to_string());
        sources.insert("date".into(), path.to_path_buf());
    }
    let slug = prefix.map_or(stem.as_str(), |(_, rest)| rest).to_string();
    Placed {
        route: Route {
            url: String::new(),
            file: PathBuf::new(),
        },
        slug,
        dated: false,
        redirects: None,
    }
}

/// A page's own `aliases`, each checked; every problem is returned.
fn read_aliases(value: Option<&serde_json::Value>) -> Result<Box<[Box<str>]>, Vec<String>> {
    let not_a_list = || vec!["`aliases` must be a list of addresses".to_string()];
    let items = match value {
        None | Some(serde_json::Value::Null) => return Ok(Box::default()),
        Some(serde_json::Value::Array(items)) => items,
        Some(_) => return Err(not_a_list()),
    };
    let mut aliases = Vec::with_capacity(items.len());
    let mut errors = Vec::new();
    for item in items {
        match item.as_str() {
            Some(alias) => match crate::redirects::check_alias(alias) {
                Ok(()) => aliases.push(Box::from(alias)),
                Err(e) => errors.push(e),
            },
            None => errors.extend(not_a_list()),
        }
    }
    if errors.is_empty() {
        Ok(aliases.into_boxed_slice())
    } else {
        Err(errors)
    }
}

/// The page's redirects, or `None` when there are none and nothing to note.
pub(crate) fn page_redirects(
    aliases: Box<[Box<str>]>,
    prev: Box<[Box<str>]>,
    prev_unknown: Box<[Box<str>]>,
) -> Option<Box<PageRedirects>> {
    // Its own aliases stand in for a previous address `prev_address` couldn't give.
    let prev_unknown = if aliases.is_empty() {
        prev_unknown
    } else {
        Box::default()
    };
    (!aliases.is_empty() || !prev.is_empty() || !prev_unknown.is_empty()).then(|| {
        Box::new(PageRedirects {
            aliases,
            prev,
            prev_unknown,
        })
    })
}

/// Whether an output file is in the `__reuben/` folder, which the dev server keeps, as Windows reads the name: in any
/// case, and without trailing dots and spaces, so `__Reuben/` and `__reuben./` are the same folder.
fn is_reserved(file: &Path) -> bool {
    file.components().next().is_some_and(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|name| windows_name(name).eq_ignore_ascii_case("__reuben"))
    })
}

/// A file or folder name as Windows stores it, which drops trailing dots and spaces.
fn windows_name(name: &str) -> &str {
    name.trim_end_matches(['.', ' '])
}

/// An output file's key for telling files apart: its path as macOS and Windows read it, lower-cased, since there
/// `Notes/` and `notes/` are the same directory, and on Windows without each name's trailing dots and spaces, since
/// `notes./` and `notes /` are `notes/` too.
pub(crate) fn output_key(file: &Path) -> Cow<'_, str> {
    let text = file.to_string_lossy();
    // A name ends at a separator or at the end of the path; one pass over the bytes, as this runs for every file.
    let trailing = |s: &str| {
        let b = s.as_bytes();
        let trims = |c: u8| c == b'.' || c == b' ';
        b.last().is_some_and(|&c| trims(c))
            || b.windows(2)
                .any(|w| trims(w[0]) && std::path::is_separator(w[1] as char))
    };
    match text {
        Cow::Borrowed(s)
            if s.bytes().all(|b| b.is_ascii() && !b.is_ascii_uppercase()) && !trailing(s) =>
        {
            Cow::Borrowed(s)
        }
        text => {
            let lower = text.to_lowercase();
            if !trailing(&lower) {
                return Cow::Owned(lower);
            }
            // Each name trimmed, each separator kept as written.
            let mut key = String::with_capacity(lower.len());
            let mut rest = lower.as_str();
            while let Some(at) = rest.find(std::path::is_separator) {
                let sep = rest[at..].chars().next().unwrap_or('/');
                key.push_str(windows_name(&rest[..at]));
                key.push(sep);
                rest = &rest[at + sep.len_utf8()..];
            }
            key.push_str(windows_name(rest));
            Cow::Owned(key)
        }
    }
}

/// Each folder above an [`output_key`], as the text before one of its separators: slicing the key is cheaper than
/// `Path::ancestors`, which parses the path again for every step.
pub(crate) fn key_folders(key: &str) -> impl Iterator<Item = &str> {
    key.char_indices()
        .filter(|&(_, c)| std::path::is_separator(c))
        .map(|(i, _)| &key[..i])
        .filter(|name| !name.is_empty())
}

/// Whether two output files are the same file on macOS or Windows, by their [`output_key`]s.
pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    output_key(a) == output_key(b)
}

/// Every folder and file name in an output path is a plain name, which no `\` or `:` is in.
pub(crate) fn check_file_names(file: &Path) -> Result<(), String> {
    let empty = file.components().find_map(|c| match c {
        Component::Normal(s) => {
            let s = s.to_string_lossy();
            windows_name(&s).is_empty().then(|| s.into_owned())
        }
        _ => None,
    });
    if let Some(name) = empty {
        return Err(format!(
            "the address builds to `{}`, and `{name}` is only dots or spaces, which Windows can't use as a name",
            file.display()
        ));
    }
    let bad = file.components().find_map(|c| match c {
        Component::Normal(s) => {
            let s = s.to_string_lossy();
            s.contains(['\\', ':']).then(|| s.into_owned())
        }
        other => Some(other.as_os_str().to_string_lossy().into_owned()),
    });
    match bad {
        None => Ok(()),
        Some(bad) => Err(format!(
            "the address builds to `{}`, and `{bad}` isn't a plain folder or file name (no `\\` or `:`)",
            file.display()
        )),
    }
}

/// A page's 0.6 slug: the last segment of its URL.
fn last_segment(url: &str) -> String {
    url.trim_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string()
}

/// The route a page that failed to load would have had without `slug` or `address`: by its path, with any date
/// prefix taken off its file name.
fn default_route(rel: &Path, trailing_slash: bool) -> Route {
    let stem = rel.file_stem().map(|s| s.to_string_lossy());
    match stem.as_deref().and_then(date_prefix) {
        Some((_, rest)) => route_with_slug(rel, rest, trailing_slash),
        None => route_for_page(rel, trailing_slash),
    }
}

/// The path-based route of an ordinary page at `rel` with its last segment replaced by `slug`. Only a real `index.md`
/// or top-level `404.md` gets those pages' addresses, so a slug of `index` or `404` is an ordinary segment.
fn route_with_slug(rel: &Path, slug: &str, trailing_slash: bool) -> Route {
    let mut parts: Vec<String> = rel
        .parent()
        .unwrap_or(Path::new(""))
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    parts.push(slug.to_string());
    let mut file: PathBuf = parts.iter().collect();
    if trailing_slash {
        file.push("index.html");
        Route {
            url: format!("/{}/", parts.join("/")),
            file,
        }
    } else {
        file.set_file_name(format!("{slug}.html"));
        Route {
            url: format!("/{}", parts.join("/")),
            file,
        }
    }
}

/// The merged front matter's `a11y` table, which may switch rules off for the page.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PageA11y {
    #[serde(default)]
    disable: Vec<String>,
}

/// The rules on for a page: `base` minus the `a11y.disable` of every layer, from the outermost `_dir.toml` down to
/// the page's own front matter, so a layer adds to the ones above it. Each layer is a front matter map and the file
/// it came from. Problems are blamed on the layer's own file, and every one is reported.
fn page_rules(
    base: RuleSet,
    layers: &[(&serde_json::Map<String, serde_json::Value>, &Path)],
) -> Result<RuleSet, Vec<Error>> {
    let mut rules = base;
    let mut errors = Vec::new();
    for (layer, file) in layers {
        let Some(table) = layer.get(frontmatter::A11Y_KEY) else {
            continue;
        };
        match frontmatter::type_table::<PageA11y>(table, &[]) {
            Ok(parsed) => {
                let (next, unknown) = check::switch_off(rules, &parsed.disable);
                rules = next;
                errors.extend(
                    unknown
                        .into_iter()
                        .map(|id| Error::new(*file, ErrorKind::UnknownRule(id))),
                );
            }
            Err(problems) => errors.extend(problems.into_iter().map(|e| {
                Error::new(
                    *file,
                    ErrorKind::Config(format!("`a11y` front matter: {e}")),
                )
            })),
        }
    }
    if errors.is_empty() {
        Ok(rules)
    } else {
        Err(errors)
    }
}

/// A page is excluded when it is a draft itself or sits under a folder drafted by `_dir.toml` or by its `index.md`.
fn mark_draft_excluded(pages: &mut [Page], dirs: &DirDefaults) {
    let drafted_by_index: HashSet<&Path> = pages
        .iter()
        .filter(|p| p.front_matter.draft && p.rel.file_name().is_some_and(|n| n == "index.md"))
        .filter_map(|p| p.rel.parent())
        // The home page's own `draft` hides only itself.
        .filter(|d| !d.as_os_str().is_empty())
        .collect();
    let excluded: Vec<bool> = pages
        .iter()
        .map(|p| {
            let dir = p.rel.parent().unwrap_or(Path::new(""));
            p.front_matter.draft
                || dirs.folder_drafted(dir)
                || dir.ancestors().any(|d| drafted_by_index.contains(d))
        })
        .collect();
    for (page, excluded) in pages.iter_mut().zip(excluded) {
        page.draft_excluded = excluded;
    }
}

/// True when `rel` (under `static_dir`) is the sidecar script of a static template, compared case-insensitively
/// because a case-insensitive filesystem resolves the sidecar whatever its case.
pub(crate) fn is_static_sidecar(pages: &[Page], static_dir: &Path, rel: &Path) -> bool {
    let lower = |p: &Path| p.to_string_lossy().to_lowercase();
    let file = lower(&static_dir.join(rel));
    pages
        .iter()
        .any(|p| p.from_static && p.sidecar.as_deref().is_some_and(|s| lower(s) == file))
}

/// Whether the content walk loads the file at `rel` (under `content/`) as a page, template or asset.
pub(crate) fn content_walk_loads(rel: &Path) -> bool {
    let Some(name) = rel.file_name() else {
        return false;
    };
    let is_markdown = rel.extension().is_some_and(|e| e == "md");
    if !is_markdown && name == "_dir.toml" {
        return false;
    }
    // Sidecars hold build scripts, which must never be published.
    if rel
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("rhai"))
    {
        return false;
    }
    // `_name.md` is an include and no `_` file is published. `_name.css` partials stay loaded so a stylesheet can
    // import them; the CSS pass never writes them out.
    if !is_css(rel) && name.to_string_lossy().starts_with('_') {
        return false;
    }
    !is_junk(rel)
}

/// OS and editor leftovers that are never published, wherever they sit.
pub(crate) fn is_junk(rel: &Path) -> bool {
    rel.file_name().is_some_and(|n| {
        let n = n.to_string_lossy();
        n == ".DS_Store"
            || n == "Thumbs.db"
            || n.starts_with(".#")
            || n.starts_with(".goutputstream-")
            || [".swp", ".swx", ".kate-swp", ".tmp", "~"]
                .iter()
                .any(|end| n.ends_with(end))
    })
}

/// Whether a drafted folder (by `_dir.toml` or a draft `index.md`) hides the asset at `rel`.
fn asset_drafted(rel: &Path, pages: &[Page], dirs: &DirDefaults) -> bool {
    let dir = rel.parent().unwrap_or(Path::new(""));
    dirs.folder_drafted(dir)
        || pages.iter().any(|p| {
            p.front_matter.draft
                && !p.from_static
                && p.rel.file_name().is_some_and(|n| n == "index.md")
                && p.rel
                    .parent()
                    .is_some_and(|d| !d.as_os_str().is_empty() && dir.ancestors().any(|a| a == d))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn static_template(sidecar: Option<&str>) -> Page {
        Page {
            kind: PageKind::Template {
                escape: Escape::None,
            },
            from_static: true,
            source: PathBuf::from("/s/static/side.css"),
            front_matter: frontmatter::from_value_all(
                serde_json::json!({"title": "T"})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap(),
            body: "".into(),
            body_line: 1,
            rel: PathBuf::from("side.css"),
            sidecar: sidecar.map(PathBuf::from),
            route: route_for_template(Path::new("side.css"), true),
            slug: "side.css".into(),
            dated: false,
            redirects: None,
            front_matter_sources: Default::default(),
            draft_excluded: false,
            memberships: Default::default(),
            scripts: Default::default(),
            pre_block: None,
            modules: ModuleSet::default(),
            own_modules: None,
            rules: RuleSet::all(),
            instance: None,
            generator: None,
            paginate: None,
            pager: None,
            terms: None,
        }
    }

    #[test]
    fn pages_of_one_source_have_distinct_keys_that_sort_by_source_first() {
        let item = |slug: &str| {
            let mut page = static_template(None);
            page.instance = Some(Arc::new(Instance {
                slug: slug.into(),
                item: InstanceItem::Data(slug.into()),
                key: slug.into(),
                collection: "".into(),
                collection_drafts_only: false,
            }));
            page
        };
        let (own, bob, alice) = (static_template(None), item("bob"), item("alice"));
        let mut other = static_template(None);
        other.source = PathBuf::from("/s/static/a.css");
        assert_ne!(alice.key(), bob.key());
        assert_ne!(alice.key(), own.key());
        let mut keys = vec![bob.key(), own.key(), alice.key(), other.key()];
        keys.sort();
        assert_eq!(keys, [other.key(), own.key(), alice.key(), bob.key()]);
        // An owned key hashes and compares as the borrowed one it was made from.
        let mut owned: Vec<PageKey> = keys.iter().map(|k| k.owned()).collect();
        owned.reverse();
        owned.sort();
        assert!(owned.iter().map(PageKey::borrowed).eq(keys.iter().copied()));
        let set: HashSet<PageKey> = owned.into_iter().collect();
        assert!(keys.iter().all(|k| set.contains(k.view())));
        assert!(!set.contains(item("carol").key().view()));
        assert_eq!(
            alice.key().to_string(),
            "/s/static/side.css (item \"alice\")"
        );
        assert_eq!(own.key().to_string(), "/s/static/side.css");
    }

    #[test]
    fn numbered_pages_sort_by_number_after_the_files_own_page() {
        let numbered = |n: u32| {
            let mut page = static_template(None);
            page.pager = Some(PagerRef {
                set: crate::paginate::PagerSet::empty(),
                number: NonZeroU32::new(n).unwrap(),
            });
            page
        };
        let (own, first, second, tenth) = (
            static_template(None),
            numbered(1),
            numbered(2),
            numbered(10),
        );
        // Page 1 is the file's own page.
        assert_eq!(first.key(), own.key());
        assert!(!first.is_derived() && !own.is_derived());
        assert!(second.is_derived() && tenth.is_derived());
        let mut keys = vec![tenth.key(), own.key(), second.key()];
        keys.sort();
        assert_eq!(keys, [own.key(), second.key(), tenth.key()]);
        let mut owned: Vec<PageKey> = keys.iter().map(|k| k.owned()).collect();
        owned.reverse();
        owned.sort();
        assert!(owned.iter().map(PageKey::borrowed).eq(keys.iter().copied()));
        let set: HashSet<PageKey> = owned.into_iter().collect();
        assert!(keys.iter().all(|k| set.contains(k.view())));
        assert_eq!(second.key().to_string(), "/s/static/side.css (page 2)");
    }

    fn n(n: u32) -> NonZeroU32 {
        NonZeroU32::new(n).unwrap()
    }

    fn item_page(slug: &str, number: u32) -> InstanceId {
        InstanceId::ItemPage(slug.into(), n(number))
    }

    fn item_id(slug: &str) -> InstanceId {
        InstanceId::Item(slug.into())
    }

    /// Every kind of instance, with `ItemPage(s, 1)`, which no page is given, and slugs a prefix of another's and
    /// empty, where an order on anything but the whole value would tie.
    fn every_kind_of_instance() -> Vec<InstanceId> {
        vec![
            item_id(""),
            item_id("go"),
            item_id("rust"),
            item_id("rusty"),
            item_page("", 1),
            item_page("", 2),
            item_page("go", 1),
            item_page("go", 2),
            item_page("go", 10),
            item_page("rust", 1),
            item_page("rust", 2),
            item_page("rust", 3),
            item_page("rusty", 2),
            InstanceId::Page(n(1)),
            InstanceId::Page(n(2)),
            InstanceId::Page(n(10)),
        ]
    }

    /// An item's numbered pages follow it and come before the next item, in number order, so `Site::pages` keeps
    /// each item's pages together.
    #[test]
    fn an_items_numbered_pages_sort_after_it_and_before_the_next_item() {
        let mut ids = vec![
            item_page("rust", 3),
            item_id("rusty"),
            item_id("go"),
            item_page("rust", 2),
            item_id("rust"),
            item_page("go", 10),
            item_page("go", 2),
        ];
        let want = vec![
            item_id("go"),
            item_page("go", 2),
            item_page("go", 10),
            item_id("rust"),
            item_page("rust", 2),
            item_page("rust", 3),
            item_id("rusty"),
        ];
        let mut refs: Vec<InstanceRef<'_>> = ids.iter().map(InstanceId::borrowed).collect();
        refs.sort();
        assert!(
            refs.iter()
                .copied()
                .eq(want.iter().map(InstanceId::borrowed))
        );
        ids.sort();
        assert_eq!(ids, want);
        assert!(InstanceId::Page(n(2)) < InstanceId::Page(n(10)));
        assert!(InstanceRef::Page(n(2)) < InstanceRef::Page(n(10)));
    }

    /// The owned and borrowed forms order alike, and two instances compare equal exactly when they are equal, so
    /// `Ord` agrees with `Eq` and `Hash` for every pair, `Item(s)` and `ItemPage(s, 1)` included.
    #[test]
    fn instances_order_as_they_compare_equal_in_both_forms() {
        use std::cmp::Ordering;
        let all = every_kind_of_instance();
        assert_ne!(item_id("x"), item_page("x", 1));
        assert_ne!(item_id("x").cmp(&item_page("x", 1)), Ordering::Equal);
        assert_ne!(item_id("").cmp(&InstanceId::Page(n(1))), Ordering::Equal);
        for a in &all {
            for b in &all {
                let (ra, rb) = (a.borrowed(), b.borrowed());
                assert_eq!(a.cmp(b), ra.cmp(&rb), "{a:?} against {b:?}");
                assert_eq!(a.partial_cmp(b), Some(a.cmp(b)), "{a:?} against {b:?}");
                assert_eq!(
                    ra.partial_cmp(&rb),
                    Some(ra.cmp(&rb)),
                    "{a:?} against {b:?}"
                );
                assert_eq!(a.cmp(b) == Ordering::Equal, a == b, "{a:?} against {b:?}");
                assert_eq!(
                    ra.cmp(&rb) == Ordering::Equal,
                    ra == rb,
                    "{a:?} against {b:?}"
                );
                assert_eq!(a.cmp(b), b.cmp(a).reverse(), "{a:?} against {b:?}");
                assert_eq!(ra.owned(), *a);
                for c in &all {
                    if a < b && b < c {
                        assert!(a < c, "{a:?}, {b:?}, {c:?}");
                    }
                }
            }
        }
    }

    /// Each instance hashes the same in both forms, so a map of bare ids can be looked up with borrowed ones, and
    /// the two enums must keep their variants in the same order.
    #[test]
    fn instances_hash_alike_in_both_forms() {
        use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
        let hasher = BuildHasherDefault::<DefaultHasher>::default();
        for id in every_kind_of_instance() {
            assert_eq!(
                hasher.hash_one(&id),
                hasher.hash_one(id.borrowed()),
                "{id:?}"
            );
        }
    }

    /// A map keyed by `PageKey` finds every key, item pages included, by the borrowed form, as a `BTreeMap` and as
    /// a `HashMap`.
    #[test]
    fn maps_keyed_by_page_find_item_pages_by_the_borrowed_key() {
        let keys: Vec<PageKey> = every_kind_of_instance()
            .into_iter()
            .map(|instance| PageKey {
                source: "/s/content/tags/term.md".into(),
                instance: Some(instance),
            })
            .chain([PageKey::new("/s/content/tags/term.md")])
            .collect();
        let tree: BTreeMap<PageKey, usize> = keys
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, k)| (k, i))
            .collect();
        let hash: HashMap<PageKey, usize> = keys
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, k)| (k, i))
            .collect();
        assert_eq!(tree.len(), keys.len());
        assert_eq!(hash.len(), keys.len());
        for (i, key) in keys.iter().enumerate() {
            let borrowed = key.borrowed();
            assert_eq!(tree.get(borrowed.view()), Some(&i), "{key:?}");
            assert_eq!(hash.get(borrowed.view()), Some(&i), "{key:?}");
        }
        let missing = PageKeyRef {
            source: Path::new("/s/content/tags/term.md"),
            instance: Some(InstanceRef::ItemPage("rust", n(4))),
        };
        assert_eq!(tree.get(missing.view()), None);
        assert_eq!(hash.get(missing.view()), None);
    }

    /// A page of an item keys as the item on its first page and as its numbered page after, shown as such.
    #[test]
    fn a_numbered_page_of_an_item_keys_by_its_slug_and_number() {
        let page = |number: u32| {
            let mut page = static_template(None);
            page.instance = Some(Arc::new(Instance {
                slug: "rust".into(),
                item: InstanceItem::Data("rust".into()),
                key: "rust".into(),
                collection: "".into(),
                collection_drafts_only: false,
            }));
            page.pager = Some(PagerRef {
                set: crate::paginate::PagerSet::empty(),
                number: n(number),
            });
            page
        };
        let (first, second) = (page(1), page(2));
        assert_eq!(first.key().instance, Some(InstanceRef::Item("rust")));
        assert_eq!(
            second.key().instance,
            Some(InstanceRef::ItemPage("rust", n(2)))
        );
        assert!(first.is_derived() && second.is_derived());
        assert!(first.key() < second.key());
        assert_eq!(
            second.key().to_string(),
            "/s/static/side.css (item \"rust\", page 2)"
        );
    }

    #[test]
    fn sidecar_match_ignores_case_without_touching_the_filesystem() {
        let pages = [static_template(Some("/s/static/side.rhai"))];
        let dir = Path::new("/s/static");
        assert!(is_static_sidecar(&pages, dir, Path::new("side.RHAI")));
        assert!(is_static_sidecar(&pages, dir, Path::new("side.rhai")));
        assert!(!is_static_sidecar(&pages, dir, Path::new("other.rhai")));
        let none = [static_template(None)];
        assert!(!is_static_sidecar(&none, dir, Path::new("side.rhai")));
    }

    const ALL_RULES_OFF: &str = "[a11y]\ndisable = [\"heading-order\",\"link-text\",\"img-alt\",\"heading-id-unique\",\"table-header\",\"html-lang\",\"page-title\",\"single-h1\",\"main-landmark\",\"id-unique\",\"form-label\",\"link-target\",\"region-name\",\"missing-field\",\"shadowed-function\"]\n";

    fn site_dir(files: &[(&str, &str)]) -> assert_fs::TempDir {
        use assert_fs::prelude::*;
        let tmp = assert_fs::TempDir::new().unwrap();
        for (path, text) in files {
            tmp.child(path).write_str(text).unwrap();
        }
        tmp
    }

    #[test]
    fn pages_bind_their_folders_modules_and_static_pages_only_their_own() {
        let tmp = site_dir(&[
            ("modules/a.rhai", "fn f() { 1 }"),
            ("modules/b.rhai", "fn f() { 1 }"),
            ("modules/c.rhai", "fn f() { 1 }"),
            ("content/_dir.toml", "modules = [\"a\"]\n"),
            ("content/shop/_dir.toml", "modules = [\"b\"]\n"),
            ("content/shop/p.md", "---\ntitle: P\nmodules: [c]\n---\nP\n"),
            ("content/q.md", "---\ntitle: Q\n---\nQ\n"),
            ("static/s.html", "---\nmodules: [c]\n---\nS\n"),
        ]);
        let site = Site::load(tmp.path()).unwrap();
        assert!(site.load_errors.is_empty(), "{:#?}", site.load_errors);
        let aliases = |name: &str| -> Vec<String> {
            let page = site
                .pages
                .iter()
                .find(|p| p.source.ends_with(name))
                .unwrap();
            page.modules.iter().map(|b| b.alias.clone()).collect()
        };
        assert_eq!(aliases("shop/p.md"), ["a", "b", "c"]);
        assert_eq!(aliases("content/q.md"), ["a"]);
        assert_eq!(aliases("static/s.html"), ["c"]);
    }

    /// How many pages under `dir` had their finished HTML tokenized.
    fn html_scans(dir: &Path) -> usize {
        check::HTML_SCANS
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.starts_with(dir))
            .count()
    }

    /// Reuses whatever an earlier render rendered.
    struct Stored(HashMap<PageKey, Rendered>);

    impl Reuse for Stored {
        fn reuse(
            &self,
            page: &Page,
            _: &AssetMap,
            _: bool,
            _: &dyn Fn() -> Option<PagerHash>,
        ) -> Option<Rendered> {
            self.0.get(page.key().view()).cloned()
        }
    }

    /// A render's result in a form two renders can be compared by: every output file, then the errors or the report.
    fn comparable(result: &RenderResult) -> String {
        match result {
            Ok((output, report)) => format!("{:?}\n{report:?}", output.files),
            Err(failure) => format!("{failure:?}"),
        }
    }

    fn reuse_site(hash: bool) -> assert_fs::TempDir {
        site_dir(&[
            (
                "reuben.toml",
                &format!("base_url = \"https://x.dev/\"\n[assets]\nhash = {hash}\n"),
            ),
            (
                "layouts/default.html",
                "<html lang=\"en\"><head><title>{{ page.title }}</title><link rel=\"stylesheet\" href=\"{{ asset(\"site.css\") }}\"></head><body><main>{{ content }}</main></body></html>",
            ),
            ("static/site.css", "body { color: red }"),
            ("static/img/a.png", "png"),
            (
                "content/index.md",
                "---\ntitle: Home\n---\n# Home\n\n[Guide](@/guide/a.md) ![logo](/img/a.png)\n\n[nowhere](/nope/)\n",
            ),
            (
                "content/guide/a.md",
                "---\ntitle: A\n---\n# A\n\n{{ collections.guide.len() }}\n\n<img src=\"/img/a.png\">\n",
            ),
            (
                "content/guide/b.md",
                "---\ntitle: B\n---\n# B\n\n[back](@/index.md#home)\n",
            ),
            (
                "static/feed.xml",
                "---\ntitle: feed\n---\n<feed>{{ collections.guide.pages.map(|p| p.title) }}</feed>\n",
            ),
        ])
    }

    #[test]
    fn reusing_every_page_renders_none_and_matches_a_render() {
        for hash in [false, true] {
            let tmp = reuse_site(hash);
            let site = Site::load(tmp.path()).unwrap();
            let opts = RenderOptions {
                drafts: false,
                jobs: None,
            };
            let clean = site.render(&opts);
            let (first, done) = site.render_reusing(&opts, &Stored(HashMap::new()));
            assert_eq!(comparable(&first), comparable(&clean), "hash = {hash}");
            assert_eq!(done.len(), 4, "every page renders the first time");
            let stored = Stored(
                done.into_iter()
                    .map(|d| (d.key, d.result.expect("every page renders")))
                    .collect(),
            );
            let site = Site::load(tmp.path()).unwrap();
            let (second, done) = site.render_reusing(&opts, &stored);
            assert!(done.is_empty(), "nothing renders the second time");
            assert_eq!(comparable(&second), comparable(&clean), "hash = {hash}");
        }
    }

    #[test]
    fn reused_pages_keep_their_findings_in_order() {
        let tmp = reuse_site(false);
        let site = Site::load(tmp.path()).unwrap();
        let opts = RenderOptions {
            drafts: false,
            jobs: None,
        };
        let (Ok((_, clean)), done) = site.render_reusing(&opts, &Stored(HashMap::new())) else {
            panic!("the site renders");
        };
        assert!(
            !clean.findings.is_empty(),
            "the site has a link-target finding"
        );
        let stored = Stored(
            done.into_iter()
                .filter(|d| !d.key.source.ends_with("b.md"))
                .map(|d| (d.key, d.result.unwrap()))
                .collect(),
        );
        let (Ok((_, again)), done) = site.render_reusing(&opts, &stored) else {
            panic!("the site renders");
        };
        assert_eq!(done.len(), 1);
        assert_eq!(again, clean);
    }

    /// A result handed out for reuse shares its text, findings, links, ids and anchors with the stored one.
    #[test]
    fn a_reused_result_shares_everything() {
        let tmp = reuse_site(false);
        let site = Site::load(tmp.path()).unwrap();
        let opts = RenderOptions {
            drafts: false,
            jobs: None,
        };
        let (_, done) = site.render_reusing(&opts, &Stored(HashMap::new()));
        let stored = Stored(
            done.into_iter()
                .map(|d| (d.key, d.result.unwrap()))
                .collect(),
        );
        let index = site.pages.iter().find(|p| p.rel == Path::new("index.md"));
        let index = index.unwrap();
        let reused = stored
            .reuse(index, &AssetMap::new(false, "/"), false, &|| None)
            .unwrap();
        let kept = &stored.0[index.key().view()];
        assert!(Arc::ptr_eq(&reused.html, &kept.html));
        assert!(Arc::ptr_eq(&reused.findings, &kept.findings));
        assert!(Arc::ptr_eq(&reused.links, &kept.links));
        assert!(Arc::ptr_eq(&reused.anchors, &kept.anchors));
        assert!(Arc::ptr_eq(
            reused.ids.as_ref().unwrap(),
            kept.ids.as_ref().unwrap()
        ));
        assert!(!reused.links.is_empty());
    }

    /// A site whose findings come from every page, from its layout and an include, from links and images a data file
    /// supplies, from anchors, unbuilt links and a static template, and which the render's sort puts in the same order
    /// as the old key sort does on the same findings shuffled.
    #[test]
    fn findings_sort_the_same_as_the_key_sort_on_a_whole_site() {
        let mut files: Vec<(String, String)> = vec![
            (
                "reuben.toml".into(),
                "title = \"T\"\nbase_url = \"https://x.dev/\"\n".into(),
            ),
            (
                "layouts/default.html".into(),
                "<html><head></head><body><h3>Skip</h3><a href=\"/gone/\">here</a>{{ include(\"bad.md\") }}<main>{{ content }}</main><img src=\"/x.png\"></body></html>".into(),
            ),
            (
                "includes/bad.md".into(),
                "<a href=\"/nope/\">click here</a> <img src=\"/i.png\">\n".into(),
            ),
            (
                "data/links.toml".into(),
                "[[items]]\nurl = \"/missing/\"\nlabel = \"here\"\n[[items]]\nurl = \"/also-missing.png\"\nlabel = \"more\"\n".into(),
            ),
            (
                "static/page.html".into(),
                "---\ntitle: S\n---\n<html><body><a href=\"/nowhere/\">read more</a><h1>A</h1><h1>B</h1></body></html>\n".into(),
            ),
        ];
        for folder in ["", "b/", "a/", "a/b/", "z/"] {
            for name in ["x", "c", "m", "index", "c-d"] {
                files.push((
                    format!("content/{folder}{name}.md"),
                    format!(
                        "---\ntitle: {name}\n---\n# One\n\n# Two\n\n#### Deep\n\n[here](/{folder}none/) [x](/#nope) ![](/p.png)\n\n{{{{ data.links.items.map(|i| `<a href=\"${{i.url}}\">${{i.label}}</a>`) }}}}\n\n<img src=\"/q.png\">\n\n{{{{ include(\"bad.md\") }}}}\n"
                    ),
                ));
            }
        }
        let refs: Vec<(&str, &str)> = files
            .iter()
            .map(|(p, t)| (p.as_str(), t.as_str()))
            .collect();
        let tmp = site_dir(&refs);
        let new = render_site(tmp.path());
        if let Err(failure) = &new {
            panic!("{:#?}", failure.errors);
        }
        let new = match &new {
            Ok((_, report)) => report.findings.clone(),
            Err(failure) => failure.findings.clone(),
        };
        let mut old = new.clone();
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = |bound: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % bound as u64) as usize
        };
        for i in (1..old.len()).rev() {
            old.swap(i, next(i + 1));
        }
        assert_ne!(old, new);
        check::legacy_sort(&mut old);
        old.dedup();
        assert!(new.len() > 150, "{} findings", new.len());
        let rules: HashSet<Rule> = new.iter().map(|f| f.rule).collect();
        assert!(rules.len() >= 5, "{rules:?}");
        assert!(new.iter().any(|f| f.include.is_some()));
        assert!(
            new.iter()
                .any(|f| f.rule == Rule::LinkTarget && f.built.is_some())
        );
        assert!(
            new.iter()
                .any(|f| f.rule == Rule::LinkTarget && f.location.is_some())
        );
        assert_eq!(new, old);
    }

    fn render_site(dir: &Path) -> Result<(Output, BuildReport), Failure> {
        Site::load(dir)
            .map_err(Failure::from)?
            .render(&RenderOptions {
                drafts: false,
                jobs: None,
            })
    }

    fn no_anchor_fragments(failure: &Failure) -> Vec<String> {
        failure
            .errors
            .iter()
            .filter_map(|e| match &e.kind {
                ErrorKind::Link {
                    problem: LinkProblem::NoAnchor { fragment, .. },
                    ..
                } => Some(fragment.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_template_layout_without_headings_does_not_scan_the_page() {
        let tmp = site_dir(&[
            ("reuben.toml", ALL_RULES_OFF),
            (
                "content/t.html",
                "---\ntitle: T\nlayout: wrap.html\n---\n<h2 id=\"a\">A</h2>\n",
            ),
            ("layouts/wrap.html", "<main>{{ content }}</main>"),
        ]);
        render_site(tmp.path()).unwrap();
        assert_eq!(html_scans(tmp.path()), 0);
    }

    #[test]
    fn region_name_alone_does_not_start_the_html_pass() {
        let only_region_name = ALL_RULES_OFF.replace(",\"region-name\"", "");
        let tmp = site_dir(&[
            ("reuben.toml", only_region_name.as_str()),
            (
                "content/index.md",
                "---\ntitle: Home\n---\n# Home\n\n<div role=\"region\" tabindex=\"0\"></div>\n",
            ),
        ]);
        let (_, report) = render_site(tmp.path()).unwrap();
        assert_eq!(html_scans(tmp.path()), 0);
        assert_eq!(report.findings, []);
    }

    #[test]
    fn html_pass_is_skipped_when_no_rule_or_anchor_needs_it() {
        let tmp = site_dir(&[
            ("reuben.toml", ALL_RULES_OFF),
            (
                "content/index.md",
                "---\ntitle: Home\n---\n# Home\n\n[b](@/b.md)\n",
            ),
            (
                "content/b.md",
                "---\ntitle: B\n---\n# B\n\n<p id=\"x\"></p><p id=\"x\"></p>\n",
            ),
            (
                "content/raw.html",
                "---\ntitle: Raw\n---\n<p id=\"y\"></p><p id=\"y\"></p><input>\n",
            ),
        ]);
        let (output, report) = render_site(tmp.path()).unwrap();
        assert_eq!(html_scans(tmp.path()), 0);
        assert_eq!(report.findings, []);
        let html = |rel: &str| match output.files.get(Path::new(rel)) {
            Some(OutputFile::Bytes(b)) => String::from_utf8(b.to_vec()).unwrap(),
            other => panic!("{rel}: {other:?}"),
        };
        assert!(html("index.html").contains("href=\"/b/\""));
        assert!(html("b/index.html").contains(">B</h1>"));
        assert!(html("raw/index.html").contains("<input>"));
    }

    #[test]
    fn skipped_html_pass_reports_what_the_full_pass_would() {
        let mut rules = RuleSet::all();
        for rule in reuben_a11y::Rule::ALL {
            rules.disable(rule);
        }
        let mut page = static_template(None);
        page.kind = PageKind::Markdown;
        page.rules = rules;
        let html = "<html><body><p id=a></p><p id=a></p><input><a href=\"/x/\">x</a></body></html>";
        let full = check::html_pass(page.key(), &page.route.file, html, &rules, &HashSet::new());
        let skipped = check_html(&page, html, None, Vec::new(), false);
        assert_eq!(*skipped.findings, full.findings);
        assert_eq!(*skipped.links, full.links);
        assert_eq!(skipped.ids, None);
        assert_eq!(check::page_ids(&page.source, html), full.ids);
    }

    #[test]
    fn broken_anchors_are_reported_with_every_rule_off() {
        let files = [
            ("reuben.toml", ALL_RULES_OFF),
            (
                "content/a.md",
                "---\ntitle: A\n---\n# A\n\n[ok](@/b.md#there) [bad](@/b.md#nope)\n",
            ),
            (
                "content/b.md",
                "---\ntitle: B\n---\n# B\n\n## There\n\n<span id=\"raw\"></span>\n",
            ),
            (
                "content/c.md",
                "---\ntitle: C\n---\n# C\n\n[raw](@/b.md#raw)\n",
            ),
        ];
        let tmp = site_dir(&files);
        let failure = render_site(tmp.path()).unwrap_err();
        assert_eq!(no_anchor_fragments(&failure), ["nope"]);
        assert_eq!(failure.errors.len(), 1);
        // Only the page linked with a fragment is scanned.
        assert_eq!(html_scans(tmp.path()), 1);

        // A staged build reads the target back from staging.
        let tmp = site_dir(&files);
        let site = Site::load(tmp.path()).unwrap();
        let failure = site
            .build(&BuildOptions {
                drafts: false,
                out: tmp.path().join("dist"),
                jobs: None,
            })
            .unwrap_err();
        assert_eq!(no_anchor_fragments(&failure), ["nope"]);
        assert_eq!(failure.errors.len(), 1);
        assert_eq!(html_scans(tmp.path()), 1);
    }

    #[test]
    fn generated_pages_are_in_the_page_index_by_url_and_entries() {
        let page = "---\ntitle: T\ngenerate:\n  from: data.team\n  address: /team/:slug/\n---\nx\n";
        let tmp = site_dir(&[
            ("data/team.toml", "[alice]\n\n[bob]\n"),
            ("content/a.md", "---\ntitle: A\n---\na\n"),
            ("content/team/member.md", page),
        ]);
        let site = Site::load(tmp.path()).unwrap();
        let index = site.page_index(false);
        let entries: Vec<(PageKey, Target)> =
            index.entries().map(|(k, t)| (k, t.clone())).collect();
        let shown: Vec<String> = entries
            .iter()
            .map(|(k, t)| {
                let rel = k.source.strip_prefix(tmp.path()).unwrap();
                format!("{}{} {}", rel.display(), Item::from(&k.instance), t.url)
            })
            .collect();
        let member = Path::new("content").join("team").join("member.md");
        assert_eq!(
            shown,
            [
                format!("{} /a/", Path::new("content").join("a.md").display()),
                format!("{} (item \"alice\") /team/alice/", member.display()),
                format!("{} (item \"bob\") /team/bob/", member.display()),
            ]
        );
        let kept = index.kept_entries();
        assert!(index.has_entries(&kept));
        // A generated page that comes or goes is a change of the index.
        let mut gone = kept.clone();
        gone.generated.pop();
        assert!(!index.has_entries(&gone));
        let mut moved = kept.clone();
        moved.generated[1].1.url = "/crew/bob/".into();
        assert!(!index.has_entries(&moved));
        assert_eq!(
            index.plain_anchor("/team/bob/#top", "").map(|(key, _)| key),
            Some(PageKey {
                source: tmp.path().join(&member),
                instance: Some(InstanceId::Item("bob".into())),
            })
        );
    }

    #[test]
    fn a_colliding_page_is_scanned_for_ids_as_it_renders() {
        // `x/index.md` and `x.md` both write `x/index.html`, and x.md's output replaces it. The anchor is still checked
        // against `x/index.md`'s own HTML.
        let tmp = site_dir(&[
            ("reuben.toml", ALL_RULES_OFF),
            (
                "content/a.md",
                "---\ntitle: A\n---\n# A\n\n[y](@/x/index.md#only-y)\n",
            ),
            ("content/x.md", "---\ntitle: X\n---\n# X\n"),
            (
                "content/x/index.md",
                "---\ntitle: Y\n---\n# Y\n\n## Only Y\n",
            ),
        ]);
        let failure = render_site(tmp.path()).unwrap_err();
        assert!(
            failure
                .errors
                .iter()
                .any(|e| matches!(e.kind, ErrorKind::OutputCollision { .. })),
            "{failure:?}"
        );
        assert_eq!(no_anchor_fragments(&failure), Vec::<String>::new());
    }

    #[test]
    fn collisions_ignore_case_in_and_beyond_ascii() {
        // Routes are set by hand: a case-insensitive file system can't hold both spellings of a source.
        let routes = [
            "Notes/a/index.html",
            "notes/a/index.html",
            "Été/index.html",
            "été/index.html",
            "ǅ/index.html",
            "ǆ/index.html",
            "other/index.html",
        ];
        let files: Vec<(String, &str)> = (0..routes.len())
            .map(|i| (format!("content/p{i}.md"), "---\ntitle: P\n---\nP\n"))
            .collect();
        let mut all: Vec<(&str, &str)> = vec![("reuben.toml", ALL_RULES_OFF)];
        all.extend(files.iter().map(|(p, b)| (p.as_str(), *b)));
        let tmp = site_dir(&all);
        let mut site = Site::load(tmp.path()).unwrap();
        for (page, route) in site.pages.iter_mut().zip(routes) {
            page.route.file = route.into();
        }
        let pages: Vec<&Page> = site.pages.iter().collect();
        let (errors, colliding) = site.check_collisions(&pages, false, &[]);
        let mut colliding: Vec<String> = colliding.into_iter().collect();
        colliding.sort();
        assert_eq!(
            colliding,
            ["notes/a/index.html", "été/index.html", "ǆ/index.html"],
            "{errors:?}"
        );
        assert_eq!(errors.len(), 3);
    }

    /// A site with the HTML rules on, where `lazy.md` (front matter) and `quiet/` (`_dir.toml`) switch them all off
    /// when `quiet` is set. Each page has an unlabelled input, which `form-label` reports.
    fn mixed_site(quiet: bool, broken: bool) -> assert_fs::TempDir {
        let off: Vec<String> = reuben_a11y::Rule::ALL
            .into_iter()
            .filter(|r| r.runs_on_html())
            .map(|r| format!("\"{}\"", r.id()))
            .collect();
        let off = off.join(", ");
        let page_a11y = if quiet {
            format!("a11y:\n  disable: [{off}]\n")
        } else {
            String::new()
        };
        let dir_a11y = if quiet {
            format!("[a11y]\ndisable = [{off}]\n")
        } else {
            String::new()
        };
        let mut links =
            String::from("[e](@/eager.md#e-ok) [l](@/lazy.md#l-ok) [q](@/quiet/q.md#q-ok)\n");
        if broken {
            links
                .push_str("\n[e](@/eager.md#e-bad) [l](@/lazy.md#l-bad) [q](@/quiet/q.md#q-bad)\n");
        }
        let index = format!("---\ntitle: Home\n---\n# Home\n\n{links}");
        let lazy = format!("---\ntitle: L\n{page_a11y}---\n# L\n\n## L ok\n\n<input>\n");
        site_dir(&[
            ("content/index.md", &index),
            (
                "content/eager.md",
                "---\ntitle: E\n---\n# E\n\n## E ok\n\n<input>\n",
            ),
            ("content/lazy.md", &lazy),
            ("content/quiet/_dir.toml", &dir_a11y),
            (
                "content/quiet/q.md",
                "---\ntitle: Q\n---\n# Q\n\n## Q ok\n\n<input>\n",
            ),
        ])
    }

    fn build_site(dir: &Path) -> Result<BuildReport, Failure> {
        Site::load(dir)
            .map_err(Failure::from)?
            .build(&BuildOptions {
                drafts: false,
                out: dir.join("dist"),
                jobs: None,
            })
    }

    #[test]
    fn jobs_sets_the_threads_that_load_render_and_write() {
        let mut files = vec![("static/plain.txt".to_string(), "text".to_string())];
        for i in 0..24 {
            files.push((
                format!("content/p{i}.md"),
                format!("---\ntitle: P{i}\n---\nPage {i}\n"),
            ));
        }
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(p, c)| (p.as_str(), c.as_str()))
            .collect();
        let tmp = site_dir(&files);
        let root = tmp.path();
        for jobs in [1, 3] {
            let out = root.join(format!("dist{jobs}"));
            let opts = BuildOptions {
                drafts: false,
                out: out.clone(),
                jobs: Some(jobs),
            };
            Site::load_and_build(root, &LoadOptions::default(), &opts).unwrap();
            let staging = root.join(format!(".dist{jobs}.reuben-staging"));
            let work: Vec<_> = WORK_THREADS
                .lock()
                .unwrap()
                .iter()
                .filter(|(path, ..)| {
                    path.starts_with(root.join("content")) || path.starts_with(&staging)
                })
                .cloned()
                .collect();
            WORK_THREADS
                .lock()
                .unwrap()
                .retain(|(path, ..)| !path.starts_with(root));
            let count = |dir: &Path, ext: &str| {
                work.iter()
                    .filter(|(p, ..)| p.starts_with(dir) && p.extension().is_some_and(|e| e == ext))
                    .count()
            };
            assert_eq!(count(&root.join("content"), "md"), 24, "loads");
            assert_eq!(count(&staging, "html"), 24, "rendered pages");
            assert_eq!(count(&staging, "txt"), 1, "copied files");
            assert!(
                work.iter().all(|(_, _, size)| *size == jobs),
                "every step on the {jobs}-thread pool: {work:?}"
            );
            let threads: HashSet<_> = work.iter().map(|(_, id, _)| *id).collect();
            assert!(
                threads.len() <= jobs,
                "{jobs} jobs used {} threads",
                threads.len()
            );
            assert!(out.join("p0/index.html").is_file());
        }
    }

    #[test]
    fn jobs_sets_the_threads_an_incremental_rebuild_loads_with() {
        let files: Vec<(String, String)> = (0..24)
            .map(|i| {
                (
                    format!("content/p{i}.md"),
                    format!("---\ntitle: P{i}\n---\nPage {i}\n"),
                )
            })
            .collect();
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(p, c)| (p.as_str(), c.as_str()))
            .collect();
        let tmp = site_dir(&files);
        let root = tmp.path();
        for jobs in [1, 3] {
            let render = RenderOptions {
                drafts: false,
                jobs: Some(jobs),
            };
            let mut session =
                crate::incremental::Incremental::new(root, LoadOptions::default(), render);
            session.rebuild(&BTreeSet::new()).result.unwrap();
            let work: Vec<_> = WORK_THREADS
                .lock()
                .unwrap()
                .iter()
                .filter(|(path, ..)| path.starts_with(root))
                .cloned()
                .collect();
            WORK_THREADS
                .lock()
                .unwrap()
                .retain(|(path, ..)| !path.starts_with(root));
            assert_eq!(work.len(), 24, "loads: {work:?}");
            assert!(
                work.iter().all(|(_, _, size)| *size == jobs),
                "every load on the {jobs}-thread pool: {work:?}"
            );
        }
    }

    fn dist_files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        WalkDir::new(dir.join("dist"))
            .into_iter()
            .map(Result::unwrap)
            .filter(|e| e.file_type().is_file())
            .map(|e| {
                let rel = e
                    .path()
                    .strip_prefix(dir.join("dist"))
                    .unwrap()
                    .to_path_buf();
                (rel, fs::read(e.path()).unwrap())
            })
            .collect()
    }

    #[test]
    fn a_staged_build_checks_anchors_on_eager_and_lazy_pages_alike() {
        let tmp = mixed_site(true, true);
        let failure = build_site(tmp.path()).unwrap_err();
        let mut got: Vec<(PathBuf, String, String)> = failure
            .errors
            .iter()
            .map(|e| match &e.kind {
                ErrorKind::Link {
                    problem:
                        LinkProblem::NoAnchor {
                            target, fragment, ..
                        },
                    ..
                } => (
                    e.path.clone(),
                    target.display().to_string(),
                    fragment.clone(),
                ),
                other => panic!("unexpected error {other:?}"),
            })
            .collect();
        got.sort();
        let index = tmp.path().join("content/index.md");
        let want = [
            ("eager.md", "e-bad"),
            ("lazy.md", "l-bad"),
            ("quiet/q.md", "q-bad"),
        ]
        .map(|(t, f)| (index.clone(), t.to_string(), f.to_string()));
        assert_eq!(got, want);
        assert!(!tmp.path().join("dist").exists());
        // Only the two quiet pages are scanned after rendering; the rest as they render.
        let scans = |rel: &str| {
            check::HTML_SCANS
                .lock()
                .unwrap()
                .iter()
                .filter(|p| *p == &tmp.path().join("content").join(rel))
                .count()
        };
        for rel in ["index.md", "eager.md", "lazy.md", "quiet/q.md"] {
            assert_eq!(scans(rel), 1, "{rel}");
        }

        let mixed = mixed_site(true, false);
        let report = build_site(mixed.path()).unwrap();
        let all_on = mixed_site(false, false);
        let all_report = build_site(all_on.path()).unwrap();
        assert_eq!(dist_files(mixed.path()), dist_files(all_on.path()));
        let sources = |report: &BuildReport, root: &Path| -> Vec<PathBuf> {
            let mut s: Vec<PathBuf> = report
                .findings
                .iter()
                .map(|f| f.path.strip_prefix(root).unwrap().to_path_buf())
                .collect();
            s.dedup();
            s
        };
        assert_eq!(
            sources(&report, mixed.path()),
            [PathBuf::from("content/eager.md")]
        );
        assert_eq!(
            sources(&all_report, all_on.path()),
            ["content/eager.md", "content/lazy.md", "content/quiet/q.md"].map(PathBuf::from)
        );
    }

    #[test]
    fn each_html_rule_fires_alone() {
        let page = "---\ntitle: T\n---\n<html><body><p id=\"d\"></p><p id=\"d\"></p><input><div role=\"region\" tabindex=\"0\"></div><a href=\"/nope/\">x</a></body></html>\n";
        // `region-name` never starts the pass on its own; `region_name_alone_does_not_start_the_html_pass` covers it.
        let html_rules = reuben_a11y::Rule::ALL
            .into_iter()
            .filter(|&r| r.runs_on_html() && r != reuben_a11y::Rule::RegionName);
        for rule in html_rules {
            let others: Vec<String> = reuben_a11y::Rule::ALL
                .into_iter()
                .filter(|r| *r != rule)
                .map(|r| format!("\"{}\"", r.id()))
                .collect();
            let config = format!("[a11y]\ndisable = [{}]\n", others.join(","));
            let tmp = site_dir(&[("reuben.toml", &config), ("content/bad.html", page)]);
            let (_, report) = render_site(tmp.path()).unwrap();
            let rules: Vec<_> = report.findings.iter().map(|f| f.rule).collect();
            assert_eq!(rules, [rule], "{}", rule.id());
            assert_eq!(html_scans(tmp.path()), 1, "{}", rule.id());
        }
    }

    fn sidecar_probes(dir: &Path) -> usize {
        SIDECAR_PROBES
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.starts_with(dir))
            .count()
    }

    fn sidecar_of<'a>(site: &'a Site, rel: &str) -> Option<&'a Path> {
        site.pages
            .iter()
            .find(|p| p.rel == Path::new(rel))
            .unwrap_or_else(|| panic!("no page {rel}"))
            .sidecar
            .as_deref()
    }

    #[test]
    fn content_is_walked_once_and_folder_defaults_still_apply() {
        let tmp = site_dir(&[
            (
                "content/g/_dir.toml",
                "layout = \"none\"\n[params]\nx = 1\n",
            ),
            ("content/g/a.md", "---\ntitle: A\n---\nx\n"),
            ("content/bad/_dir.toml", "x = [\n"),
            ("content/bad/b.md", "---\ntitle: B\n---\nx\n"),
        ]);
        let site = Site::load(tmp.path()).unwrap();
        let content = tmp.path().join("content");
        let walks = WALKS
            .lock()
            .unwrap()
            .iter()
            .filter(|p| **p == content)
            .count();
        assert_eq!(walks, 1);
        let a = site
            .pages
            .iter()
            .find(|p| p.rel == Path::new("g/a.md"))
            .unwrap();
        assert_eq!(a.front_matter.layout.as_deref(), Some("none"));
        assert_eq!(site.load_errors.len(), 1, "{:?}", site.load_errors);
        assert!(site.load_errors[0].path.ends_with("bad/_dir.toml"));
        assert!(
            site.in_broken_dir(
                site.pages
                    .iter()
                    .find(|p| p.rel == Path::new("bad/b.md"))
                    .unwrap()
            )
        );
    }

    #[test]
    fn sidecars_are_found_from_the_walk_without_probing() {
        let page = "---\ntitle: T\n---\nx\n";
        let tmp = site_dir(&[
            ("content/plain.md", page),
            ("content/with.md", page),
            ("content/with.rhai", "let a = 1;"),
            ("content/sub/deep.md", page),
            ("content/sub/deep.rhai", "let a = 1;"),
            ("static/t.css", "---\ntitle: T\n---\nb {}\n"),
            ("static/t.rhai", "let a = 1;"),
            ("static/u.css", "---\ntitle: U\n---\nb {}\n"),
        ]);
        let site = Site::load(tmp.path()).unwrap();
        assert_eq!(sidecar_of(&site, "plain.md"), None);
        let content = tmp.path().join("content");
        assert_eq!(
            sidecar_of(&site, "with.md"),
            Some(content.join("with.rhai").as_path())
        );
        assert_eq!(
            sidecar_of(&site, "sub/deep.md"),
            Some(content.join("sub/deep.rhai").as_path())
        );
        assert_eq!(
            sidecar_of(&site, "t.css"),
            Some(tmp.path().join("static/t.rhai").as_path())
        );
        assert_eq!(sidecar_of(&site, "u.css"), None);
        assert_eq!(sidecar_probes(tmp.path()), 0);
    }

    #[test]
    fn a_sidecar_the_walk_cant_vouch_for_is_probed() {
        let page = "---\ntitle: T\n---\nx\n";
        let tmp = site_dir(&[
            ("content/case.md", page),
            ("content/case.RHAI", "let a = 1;"),
            ("content/other.md", page),
            ("content/intl/café.md", page),
        ]);
        let content = tmp.path().join("content");
        #[cfg(unix)]
        {
            fs::create_dir_all(content.join("linked")).unwrap();
            fs::write(content.join("linked/l.md"), page).unwrap();
            fs::write(tmp.path().join("real.rhai"), "let a = 1;").unwrap();
            std::os::unix::fs::symlink(tmp.path().join("real.rhai"), content.join("linked/l.rhai"))
                .unwrap();
        }
        let site = Site::load(tmp.path()).unwrap();
        // Whatever the filesystem says, as before: found on a case-insensitive one.
        let case = content.join("case.rhai");
        let expected = case.is_file().then_some(case.as_path());
        assert_eq!(sidecar_of(&site, "case.md"), expected);
        assert_eq!(sidecar_of(&site, "other.md"), None);
        #[cfg(unix)]
        assert_eq!(
            sidecar_of(&site, "linked/l.md"),
            Some(content.join("linked/l.rhai").as_path())
        );
        assert_eq!(sidecar_of(&site, "intl/café.md"), None);
        // `case.md`, `café.md` and the page beside the link are asked about; `other.md` isn't.
        let probed = if cfg!(unix) { 3 } else { 2 };
        assert_eq!(sidecar_probes(tmp.path()), probed);
    }

    #[test]
    fn render_into_streams_pages_but_not_css() {
        use assert_fs::TempDir;
        use assert_fs::prelude::*;
        let tmp = TempDir::new().unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sites/templates");
        tmp.copy_from(fixture, &["**"]).unwrap();
        let stage = tmp.path().join("stage");
        fs::create_dir_all(&stage).unwrap();
        let site = Site::load(tmp.path()).unwrap();
        let opts = RenderOptions {
            drafts: false,
            jobs: None,
        };
        let pool = Pool::new(opts.jobs);
        let (output, _) = site
            .render_into(&opts, Some(&stage), &pool, Teardown::Drop, None, None)
            .unwrap();
        let about = Path::new("about/index.html");
        assert_eq!(output.files.get(about), Some(&OutputFile::Staged));
        assert!(
            fs::read_to_string(stage.join(about))
                .unwrap()
                .contains("<h1>About</h1>")
        );
        assert!(matches!(
            output.files.get(Path::new("theme.css")),
            Some(OutputFile::Bytes(_))
        ));
        assert!(!stage.join("theme.css").exists());
    }

    /// How many body parses and code-range parses ran on a page whose body holds `marker`.
    fn parses(marker: &str) -> (usize, usize) {
        use crate::markdown;
        let log = markdown::PARSES.lock().unwrap();
        let count = |pass| {
            log.iter()
                .filter(|(p, text)| *p == pass && text.contains(marker))
                .count()
        };
        (
            count(markdown::Pass::Body),
            count(markdown::Pass::CodeRanges),
        )
    }

    fn html_of(output: &Output, file: &str) -> String {
        match output.files.get(Path::new(file)) {
            Some(OutputFile::Bytes(bytes)) => String::from_utf8(bytes.to_vec()).unwrap(),
            other => panic!("{file}: {other:?}"),
        }
    }

    #[test]
    fn each_page_is_parsed_once_when_no_script_reads_collections() {
        let tmp = site_dir(&[
            (
                "content/index.md",
                "---\ntitle: Home\n---\nparsed-once-home {{ page.toc.len() }}\n",
            ),
            (
                "content/docs/a.md",
                "---\ntitle: A\n---\n# A\n\nparsed-once-blocks `{{ x }}` {{ 1 + 1 }}\n",
            ),
            (
                "content/docs/b.md",
                "---\ntitle: B\n---\n# B\n\nparsed-once-plain text\n",
            ),
        ]);
        render_site(tmp.path()).unwrap();
        // A build runs no script scan, so a page with blocks has its code ranges found once, to render.
        assert_eq!(parses("parsed-once-home"), (1, 1));
        assert_eq!(parses("parsed-once-blocks"), (1, 1));
        assert_eq!(parses("parsed-once-plain"), (1, 0));

        // `check` renders again, and its script scan finds a page's code ranges once more.
        let lint = LoadOptions {
            lint: true,
            ..Default::default()
        };
        Site::load_with(tmp.path(), &lint)
            .unwrap()
            .render(&RenderOptions {
                drafts: false,
                jobs: None,
            })
            .unwrap();
        assert_eq!(parses("parsed-once-home"), (2, 3));
        assert_eq!(parses("parsed-once-blocks"), (2, 3));
        assert_eq!(parses("parsed-once-plain"), (2, 0));
    }

    #[test]
    fn only_collection_members_are_parsed_early_and_only_when_collections_are_read() {
        let tmp = site_dir(&[
            (
                "content/index.md",
                "---\ntitle: Home\n---\nparsed-early-home {{ collections.docs.map(|p| p.summary) }}\n",
            ),
            (
                "content/docs/a.md",
                "---\ntitle: A\n---\n# A\n\nparsed-early-blocks `{{ x }}` {{ 1 + 1 }}\n",
            ),
            (
                "content/docs/b.md",
                "---\ntitle: B\n---\n# B\n\nparsed-early-plain text\n",
            ),
        ]);
        let (output, _) = render_site(tmp.path()).unwrap();
        // The home page is in no collection, so nothing reads its summary before it renders. Its code ranges are
        // found once, to render, as a build runs no script scan.
        assert_eq!(parses("parsed-early-home"), (1, 1));
        // Members are parsed once for their summary and table of contents, and again when they render, but their
        // code ranges are found once.
        assert_eq!(parses("parsed-early-blocks"), (2, 1));
        assert_eq!(parses("parsed-early-plain"), (2, 0));
        let home = html_of(&output, "index.html");
        assert!(home.contains("parsed-early-blocks {{ x }}"), "{home}");
        assert!(home.contains("parsed-early-plain text"), "{home}");
    }

    fn items_built(dir: &Path) -> usize {
        collections::ITEMS_BUILT
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.starts_with(dir))
            .count()
    }

    #[test]
    fn collection_items_are_built_only_when_a_script_reads_collections() {
        let page = "---\ntitle: T\n---\nx\n";
        let quiet = site_dir(&[("content/docs/a.md", page), ("content/docs/b.md", page)]);
        render_site(quiet.path()).unwrap();
        assert_eq!(items_built(quiet.path()), 0);

        let reads = site_dir(&[
            ("content/docs/a.md", page),
            ("content/docs/b.md", page),
            (
                "content/index.md",
                "---\ntitle: H\n---\n{{ collections.len() }}\n",
            ),
        ]);
        render_site(reads.path()).unwrap();
        assert_eq!(items_built(reads.path()), 2);
    }

    /// A site that declares taxonomies but whose scripts read only `page.terms` builds no items and parses each page
    /// once; one whose generator reads a taxonomy builds the items of that taxonomy's carriers alone.
    #[test]
    fn a_taxonomys_carriers_get_items_only_when_something_reads_its_terms() {
        let page = |title: &str, tags: &str, marker: &str| {
            format!(
                "---\ntitle: {title}\ntags: [{tags}]\ncategories: [x]\n---\n# {title}\n\n{marker} text\n"
            )
        };
        let layout = "{{ page.terms.tags.map(|t| t.url) }}{{ content }}";
        let quiet_files = [
            (
                "reuben.toml",
                "[taxonomies.tags]\n[taxonomies.categories]\n".to_string(),
            ),
            ("layouts/default.html", layout.to_string()),
            ("content/blog/a.md", page("A", "Rust", "terms-quiet-a")),
            ("content/docs/b.md", page("B", "Web", "terms-quiet-b")),
        ];
        let files: Vec<(&str, &str)> = quiet_files.iter().map(|(p, t)| (*p, t.as_str())).collect();
        let quiet = site_dir(&files);
        let site = Site::load(quiet.path()).unwrap();
        assert!(site.pages.iter().all(|p| p.pre_block.is_none()));
        render_site(quiet.path()).unwrap();
        assert_eq!(items_built(quiet.path()), 0);
        assert_eq!(parses("terms-quiet-a"), (1, 0));
        assert_eq!(parses("terms-quiet-b"), (1, 0));

        let term = "---\ntitle: Tag\ngenerate: {from: taxonomies.tags, address: /tags/:slug/}\n---\n{{ item.pages.map(|p| p.summary) }}\n";
        let read_files = [
            (
                "reuben.toml",
                "[taxonomies.tags]\n[taxonomies.categories]\n".to_string(),
            ),
            ("content/blog/a.md", page("A", "Rust", "terms-read-a")),
            (
                "content/docs/b.md",
                "---\ntitle: B\ncategories: [x]\n---\nterms-read-b text\n".to_string(),
            ),
            ("content/tags/term.md", term.to_string()),
        ];
        let files: Vec<(&str, &str)> = read_files.iter().map(|(p, t)| (*p, t.as_str())).collect();
        let read = site_dir(&files);
        let (output, _) = render_site(read.path()).unwrap();
        let built: Vec<PathBuf> = collections::ITEMS_BUILT
            .lock()
            .unwrap()
            .iter()
            .filter_map(|p| p.strip_prefix(read.path()).ok().map(Path::to_path_buf))
            .collect();
        assert_eq!(built, [Path::new("content").join("blog").join("a.md")]);
        assert_eq!(parses("terms-read-a"), (2, 0));
        assert_eq!(parses("terms-read-b"), (1, 0));
        let rust = html_of(&output, "tags/rust/index.html");
        assert!(rust.contains("terms-read-a text"), "{rust}");
    }

    /// A page made from a member reads only its own collection's items, so with no script naming `collections`, the
    /// other collections' members are neither parsed early nor made into items.
    #[test]
    fn a_generator_over_a_collection_builds_only_that_collections_items() {
        let page = |title: &str| {
            format!("---\ntitle: {title}\n---\n# {title}\n\nonly-{title}-body text\n")
        };
        let card = "---\ntitle: Card\ngenerate:\n  from: collections.blog\n  address: /cards/:slug/\n---\n{{ item.summary }} {{ item.toc.len() }}\n";
        let files = [
            ("content/blog/a.md", page("A")),
            ("content/blog/b.md", page("B")),
            ("content/docs/c.md", page("C")),
            ("content/cards.md", card.to_string()),
        ];
        let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
        let tmp = site_dir(&files);
        let site = Site::load(tmp.path()).unwrap();
        let early: Vec<&Path> = site
            .pages
            .iter()
            .filter(|p| p.pre_block.is_some())
            .map(|p| p.rel.as_path())
            .collect();
        assert_eq!(early, [Path::new("blog/a.md"), Path::new("blog/b.md")]);
        let (output, _) = render_site(tmp.path()).unwrap();
        let mut built: Vec<PathBuf> = collections::ITEMS_BUILT
            .lock()
            .unwrap()
            .iter()
            .filter_map(|p| p.strip_prefix(tmp.path()).ok().map(Path::to_path_buf))
            .collect();
        built.sort();
        built.dedup();
        let blog = Path::new("content").join("blog");
        assert_eq!(built, [blog.join("a.md"), blog.join("b.md")]);
        let card = html_of(&output, "cards/a/index.html");
        assert!(card.contains("only-A-body text 1"), "{card}");
    }

    /// A paginated file over a collection reads only that collection's items, as a generator does.
    #[test]
    fn a_paginated_file_over_a_collection_builds_only_that_collections_items() {
        let page = |title: &str| {
            format!("---\ntitle: {title}\n---\n# {title}\n\nonly-{title}-body text\n")
        };
        let list = "---\ntitle: List\npaginate:\n  from: collections.blog\n  size: 1\n---\n\
            {{ pager.items.map(|p| p.summary + p.toc.len()) }}\n";
        let files = [
            ("content/blog/a.md", page("A")),
            ("content/blog/b.md", page("B")),
            ("content/docs/c.md", page("C")),
            ("content/list.md", list.to_string()),
        ];
        let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
        let tmp = site_dir(&files);
        let site = Site::load(tmp.path()).unwrap();
        let early: Vec<&Path> = site
            .pages
            .iter()
            .filter(|p| p.pre_block.is_some())
            .map(|p| p.rel.as_path())
            .collect();
        assert_eq!(early, [Path::new("blog/a.md"), Path::new("blog/b.md")]);
        let (output, _) = render_site(tmp.path()).unwrap();
        let mut built: Vec<PathBuf> = collections::ITEMS_BUILT
            .lock()
            .unwrap()
            .iter()
            .filter_map(|p| p.strip_prefix(tmp.path()).ok().map(Path::to_path_buf))
            .collect();
        built.sort();
        built.dedup();
        let blog = Path::new("content").join("blog");
        assert_eq!(built, [blog.join("a.md"), blog.join("b.md")]);
        let second = html_of(&output, "list/page/2/index.html");
        assert!(second.contains("only-B-body text1"), "{second}");
    }

    #[test]
    fn nothing_is_built_without_a_script_naming_collections() {
        let page = "---\ntitle: T\nweight: 2\n---\n# T\n\nx\n";
        let tmp = site_dir(&[
            (
                "reuben.toml",
                "[collections.writing]\nfolders = [\"blog\", \"essays\"]\nexclude = [\"blog/archived\"]\nwhere = \"page.weight > 1\"\n",
            ),
            ("content/blog/a.md", page),
            ("content/blog/archived/b.md", page),
            ("content/essays/c.md", page),
            ("content/index.md", "---\ntitle: H\n---\nhome\n"),
        ]);
        let site = Site::load(tmp.path()).unwrap();
        site.render(&RenderOptions {
            drafts: false,
            jobs: None,
        })
        .unwrap();
        assert_eq!(items_built(tmp.path()), 0);
        assert!(site.pages.iter().all(|p| p.pre_block.is_none()));
    }

    /// Every member reads every member's summary and table of contents, so under parallel rendering some read a page
    /// that hasn't rendered yet. The page's own `page.toc` is the one before blocks run in its sidecar and blocks,
    /// and the final one in its layout.
    #[test]
    fn early_summaries_and_tables_of_contents_are_the_same_everywhere() {
        let mut files = vec![
            (
                "layouts/default.html".to_string(),
                "<html><body>{{ content }}<p>final-toc {{ page.toc.map(|t| t.id) }}</p></body></html>\n"
                    .to_string(),
            ),
            (
                "content/index.md".to_string(),
                "---\ntitle: Home\n---\n{{ collections.docs.map(|p| p.summary + \"|\" + p.toc.map(|t| t.id)) }}\n"
                    .to_string(),
            ),
        ];
        for i in 0..24 {
            files.push((
                format!("content/docs/p{i:02}.md"),
                format!(
                    "---\ntitle: P{i}\n---\n# Head {i}\n\nSummary {i} with *em* and `{{{{ code }}}}`.\n\n## {{{{ page.title }}}}\n\n## Tail\n\nown-toc {{{{ page.toc.map(|t| t.id) }}}} sidecar {{{{ own }}}}\n\nall {{{{ collections.docs.map(|p| p.summary + \"|\" + p.toc.map(|t| t.id)) }}}}\n"
                ),
            ));
            files.push((
                format!("content/docs/p{i:02}.rhai"),
                "let own = page.toc.len();\n".to_string(),
            ));
        }
        let refs: Vec<(&str, &str)> = files
            .iter()
            .map(|(p, t)| (p.as_str(), t.as_str()))
            .collect();
        let tmp = site_dir(&refs);
        let site = Site::load(tmp.path()).unwrap();
        for jobs in [Some(1), Some(4), None] {
            let (output, _) = site
                .render(&RenderOptions {
                    drafts: false,
                    jobs,
                })
                .unwrap();
            let mut pages = vec![html_of(&output, "index.html")];
            for i in 0..24 {
                let html = html_of(&output, &format!("docs/p{i:02}/index.html"));
                assert!(
                    html.contains(&format!("own-toc head-{i}tail sidecar 2")),
                    "{html}"
                );
                assert!(
                    html.contains(&format!("final-toc head-{i}p{i}tail</p>")),
                    "{html}"
                );
                pages.push(html);
            }
            for html in &pages {
                for i in 0..24 {
                    let item = format!(
                        "Summary {i} with em and {{{{ code }}}}.|[&quot;head-{i}&quot;, &quot;tail&quot;]"
                    );
                    assert!(html.contains(&item), "{item} in {html}");
                }
            }
        }
    }

    /// Collections are read from a layout, a sidecar or a template page, with no page block naming them.
    #[test]
    fn collections_read_outside_page_blocks_still_see_summaries() {
        let member = (
            "content/docs/a.md",
            "---\ntitle: A\n---\n# Alpha\n\nAlpha summary.\n",
        );
        let read = "{{ collections.docs.map(|p| p.summary + \"|\" + p.toc.map(|t| t.id)) }}";
        let expected = "Alpha summary.|[&quot;alpha&quot;]";

        let layout = format!("<html><body>{{{{ content }}}}{read}</body></html>\n");
        let tmp = site_dir(&[member, ("layouts/default.html", &layout)]);
        let (output, _) = render_site(tmp.path()).unwrap();
        let html = html_of(&output, "docs/a/index.html");
        assert!(html.contains(expected), "{html}");

        let tmp = site_dir(&[
            member,
            ("content/b.md", "---\ntitle: B\n---\n{{ seen }}\n"),
            (
                "content/b.rhai",
                "let seen = collections.docs.map(|p| p.summary + \"|\" + p.toc.map(|t| t.id));\n",
            ),
        ]);
        let (output, _) = render_site(tmp.path()).unwrap();
        let html = html_of(&output, "b/index.html");
        assert!(html.contains(expected), "{html}");

        let template = format!("---\ntitle: L\n---\n{read}\n");
        let tmp = site_dir(&[member, ("static/list.html", &template)]);
        let (output, _) = render_site(tmp.path()).unwrap();
        let html = html_of(&output, "list/index.html");
        assert!(html.contains(expected), "{html}");
    }

    #[test]
    fn a_theme_only_layout_reading_collections_sees_summaries() {
        let tmp = site_dir(&[
            ("reuben.toml", "theme = \"theme\"\n"),
            (
                "theme/layouts/default.html",
                "<html><body>{{ content }}{{ collections.docs.map(|p| p.summary + \"|\" + p.toc.map(|t| t.id)) }}</body></html>\n",
            ),
            (
                "content/docs/a.md",
                "---\ntitle: A\n---\n# Alpha\n\nAlpha summary.\n",
            ),
        ]);
        let (output, _) = render_site(tmp.path()).unwrap();
        let html = html_of(&output, "docs/a/index.html");
        assert!(
            html.contains("Alpha summary.|[&quot;alpha&quot;]"),
            "{html}"
        );
    }

    /// The `collections` scan relies on modules not seeing a page's constants.
    #[test]
    fn a_module_cannot_reach_collections_through_global() {
        let tmp = site_dir(&[
            (
                "modules/peek.rhai",
                "fn peek() { global::collections.docs.len() }\n",
            ),
            (
                "content/index.md",
                "---\ntitle: Home\n---\n{{ import \"peek\" as p; p::peek() }}\n",
            ),
            ("content/docs/a.md", "---\ntitle: A\n---\nAlpha.\n"),
        ]);
        let failure = render_site(tmp.path()).unwrap_err();
        let messages: Vec<String> = failure.errors.iter().map(ToString::to_string).collect();
        assert!(
            messages
                .iter()
                .any(|m| m.contains("Variable not found: global::collections")),
            "{messages:?}"
        );
    }

    #[test]
    fn output_keys_read_names_as_windows_does() {
        let key = |p: &str| output_key(Path::new(p)).into_owned();
        assert!(matches!(
            output_key(Path::new("a/b.html")),
            Cow::Borrowed(_)
        ));
        assert!(matches!(output_key(Path::new("a..html")), Cow::Borrowed(_)));
        assert_eq!(key("Notes/A.html"), "notes/a.html");
        assert_eq!(key("notes./index.html"), "notes/index.html");
        assert_eq!(key("notes /x. ."), "notes/x");
        assert_eq!(key("Été./x.html"), "été/x.html");
        assert_eq!(
            key("a\\b./c"),
            if cfg!(windows) { "a\\b\\c" } else { "a\\b/c" }
        );
        assert!(same_file(
            Path::new("x./index.html"),
            Path::new("X/index.html")
        ));
        assert!(!same_file(Path::new("x.html"), Path::new("x/index.html")));
    }
}
