//! Evaluates a page: sidecar script, then its blocks in one scope, spliced into the document tree.

use std::ops::Range;
use std::sync::Arc;

use rhai::serde::to_dynamic;
use rhai::{Dynamic, Map, Scope};

use crate::blocks::{self};
use reuben_a11y::Rule;

use crate::check;
use crate::collections;
use crate::config::Config;
use crate::doc::Document;
use crate::error::{Error, ErrorKind};
use crate::frontmatter::Source;
use crate::headings::{self, TocEntry};
use crate::incremental::changes::PagerHash;
use crate::links::{self, AnchorRequest, PageIndex};
use crate::markdown;
use crate::math;
use crate::script::{PageData, PageTaxonomies, ScriptEngine};
use crate::site::{InstanceItem, Page, PageKind};
use crate::splice::{self, Output};
use crate::template::Escape;

/// The `site` scope variable: `title`, `base_url` and `params`.
pub fn site_map(config: &Config) -> Result<Map, Error> {
    let mut map = Map::new();
    map.insert("title".into(), config.title.clone().into());
    map.insert("base_url".into(), config.base_url.clone().into());
    let params = to_dynamic(&config.params).map_err(|e| {
        // The file that set `params`, when one file did; otherwise the root config.
        let mut files = config
            .sources
            .iter()
            .filter(|(k, _)| k.as_str() == "params" || k.starts_with("params."))
            .map(|(_, f)| f);
        let first = files.next();
        let blamed = match first {
            Some(f) if files.all(|g| g == f) => f.clone(),
            _ => std::path::PathBuf::from("reuben.toml"),
        };
        Error::new(
            blamed,
            ErrorKind::Config(format!("params can't be passed to scripts: {e}")),
        )
    })?;
    map.insert("params".into(), params);
    Ok(map)
}

/// The fields every page's map has whatever its front matter: those [`page_map`] sets, and a collection item's
/// `summary`.
pub(crate) const COMPUTED_FIELDS: [&str; 14] = [
    "collection",
    "collections",
    "date",
    "description",
    "draft",
    "layout",
    "path",
    "slug",
    "summary",
    "terms",
    "title",
    "toc",
    "url",
    "weight",
];

/// `toc` is the page's table of contents before blocks run, and `drafts` says whether the build has drafts, which
/// decides the URLs in `terms`.
pub(crate) fn page_map(
    page: &Page,
    config: &Config,
    toc: &[TocEntry],
    drafts: bool,
) -> Result<Map, Error> {
    let mut map = fields(page, config, toc)?;
    let terms = match &page.terms {
        Some(terms) => terms.value(drafts).clone(),
        None => Map::new().into(),
    };
    map.insert("terms".into(), terms);
    Ok(map)
}

/// [`page_map`] without `terms`.
fn fields(page: &Page, config: &Config, toc: &[TocEntry]) -> Result<Map, Error> {
    let fm = &page.front_matter;
    let mut map = extra_map(page)?;
    map.insert("title".into(), fm.title.clone().into());
    // A numbered page may be left out of a build without drafts only because a draft member fills it, and still
    // shows its file's own `draft`.
    let draft = page
        .pager
        .as_ref()
        .map_or(page.draft_excluded, |p| p.set.draft_excluded);
    map.insert("draft".into(), draft.into());
    map.insert("description".into(), opt(fm.description.clone()));
    map.insert("date".into(), opt(fm.date.clone()));
    map.insert("layout".into(), opt(fm.layout.clone()));
    map.insert("weight".into(), opt(fm.weight));
    map.insert("url".into(), page.route.url.clone().into());
    map.insert("path".into(), content_path(page).into());
    map.insert("slug".into(), page.slug.clone().into());
    // A draft is in a build only with drafts. A page that isn't one may be in either, so its scope sets the build's.
    let collection = match &page.instance {
        Some(instance) => instance.collection(page.draft_excluded).into(),
        None => collections::public_name(&page.rel, config),
    };
    map.insert("collection".into(), collection.into());
    let names: rhai::Array = page
        .memberships
        .names
        .iter()
        .map(|n| n.as_str().into())
        .collect();
    map.insert("collections".into(), names.into());
    map.insert("toc".into(), headings::toc_array(toc).into());
    Ok(map)
}

/// The page's path under `content/`, `/`-separated, as scripts see it in `page.path`.
fn content_path(page: &Page) -> String {
    page.rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// The lists a paginated file's pages take their items from at render: the built collections, and each read
/// taxonomy's terms.
#[derive(Clone, Copy)]
pub(crate) struct Lists<'a> {
    pub collections: &'a Map,
    pub taxonomies: &'a Map,
}

impl Lists<'_> {
    /// Neither, for a list whose items are known at load.
    pub(crate) fn none() -> Lists<'static> {
        static EMPTY: Map = Map::new();
        Lists {
            collections: &EMPTY,
            taxonomies: &EMPTY,
        }
    }
}

/// What one of a paginated file's pages sees as `pager` in a build with or without `drafts`, from `lists`; `None` for
/// any other page.
pub(crate) fn pager_value(page: &Page, lists: Lists<'_>, drafts: bool) -> Option<Map> {
    let pager = page.pager.as_ref()?;
    Some(pager.value(&content_path(page), lists, drafts))
}

/// The hash of what [`pager_value`] gives, worked out from the page's items where they are; `None` for a page that
/// isn't paginated.
pub(crate) fn pager_hash(page: &Page, lists: Lists<'_>, drafts: bool) -> Option<PagerHash> {
    let pager = page.pager.as_ref()?;
    // Only a collection source looks for the file's own item by its path.
    let path = match &pager.set.spec.from {
        Source::Collection(_) => content_path(page),
        Source::Data(_) | Source::Taxonomy(_) | Source::Item(_) => String::new(),
    };
    Some(PagerHash::of_pager(pager, &path, lists, drafts))
}

/// The page as a collection's `where` sees it: as scripts see it, without `toc` and `collections`, which come from
/// the body and from the collections `where` decides, and without `terms`, whose URLs come from pages made after
/// collections are decided.
pub(crate) fn where_map(page: &Page, config: &Config) -> Result<Map, Error> {
    let mut map = fields(page, config, &[])?;
    map.remove("toc");
    map.remove("collections");
    Ok(map)
}

/// The front matter fields Reuben doesn't recognize, as scripts see them. Only these can make [`page_map`] fail.
pub(crate) fn extra_map(page: &Page) -> Result<Map, Error> {
    let fail = |e: Box<rhai::EvalAltResult>| {
        Error::new(
            &page.source,
            ErrorKind::Config(format!("front matter can't be passed to scripts: {e}")),
        )
    };
    let mut map = Map::new();
    for (key, value) in page.front_matter.extra.iter() {
        map.insert(key.as_str().into(), to_dynamic(value).map_err(fail)?);
    }
    Ok(map)
}

/// What another page sees of this one before it renders: its collection item's `toc` and `summary`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreBlock {
    /// The table of contents before blocks run, which is also the page's own `page.toc` in its sidecar and blocks.
    pub toc: Vec<TocEntry>,
    /// Front matter `description`, else the plain text of the first paragraph with block placeholders removed.
    pub summary: String,
    /// Byte ranges of the body inside code, where `{{` stays literal, kept so the page's render needn't find them
    /// again.
    pub(crate) code_ranges: Box<[Range<usize>]>,
    /// The print of `toc` and `summary`, for the page's collection item, worked out once.
    pub(crate) print: crate::collections::PrintCache,
    /// The print of the front matter of the page the parse was made for, worked out once, so only on a site that
    /// reads items. A later load that takes the page rather than read it again takes its own files as they were, and
    /// so its front matter, with this parse. The pages a `generate` file makes and the pages a `paginate` file makes
    /// after its first share their file's parse, so theirs is never kept here.
    pub(crate) front_matter_print: crate::collections::PrintCache,
}

/// From one parse of the body. A body whose blocks can't be extracted has neither a toc nor a summary beyond its
/// `description`; the page's own render reports that error.
pub(crate) fn pre_block(page: &Page, math: bool) -> PreBlock {
    let description = page.front_matter.description.as_deref();
    let summary = || description.map_or_else(String::new, str::to_string);
    if page.kind != PageKind::Markdown {
        return PreBlock {
            summary: summary(),
            ..PreBlock::default()
        };
    }
    let code_ranges: Box<[Range<usize>]> = code_ranges(&page.body, math).into();
    let Ok(extracted) = blocks::extract(&page.body, page.body_line, &code_ranges) else {
        return PreBlock {
            summary: summary(),
            code_ranges,
            ..PreBlock::default()
        };
    };
    let doc = markdown::parse_extracted(&extracted, page.body_line, math);
    let mut toc = headings::toc_before_blocks(&doc);
    toc.shrink_to_fit();
    PreBlock {
        toc,
        summary: match description {
            Some(d) => d.to_string(),
            None => first_paragraph_text(&doc),
        },
        code_ranges,
        print: Default::default(),
        front_matter_print: Default::default(),
    }
}

/// The byte ranges of `body` inside code that hold a block opener, which must stay literal. [`blocks::extract`]
/// checks ranges only at an opener, so the other ranges are dropped rather than kept until the page renders.
pub(crate) fn code_ranges(body: &str, math: bool) -> Vec<Range<usize>> {
    if !markdown::has_blocks(body) {
        return Vec::new();
    }
    let bytes = body.as_bytes();
    let mut ranges = markdown::code_ranges_with(body, math);
    ranges.retain(|r| {
        bytes[r.start..(r.end + 1).min(bytes.len())]
            .windows(2)
            .any(|w| w == b"{{" || w == b"{%")
    });
    ranges
}

fn first_paragraph_text(doc: &Document) -> String {
    let Some(paragraph) = doc
        .children
        .iter()
        .find(|n| n.kind == crate::doc::NodeKind::Paragraph)
    else {
        return String::new();
    };
    let text = blocks::strip_placeholders(&crate::html::plain_text(paragraph));
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn opt<T: Clone + Send + Sync + 'static>(v: Option<T>) -> Dynamic {
    v.map_or(Dynamic::UNIT, Dynamic::from)
}

/// The site-wide scope variables every page and template sees.
pub struct SiteScopes<'a> {
    pub site: &'a Map,
    pub data: PageData<'a>,
    pub collections: &'a Map,
    /// Each taxonomy whose terms are read, by name, as scripts see it as `taxonomies`.
    pub taxonomies: PageTaxonomies<'a>,
    pub pages: &'a Arc<PageIndex>,
    /// The collection items built for the render, which a page generated from a collection's member takes its
    /// `item` from.
    pub items: &'a collections::Built,
    /// The render includes drafts.
    pub drafts: bool,
}

/// The scope for a page or template: its constants, then the sidecar script's variables.
pub fn build_scope(
    page: &Page,
    engine: &ScriptEngine,
    config: &Config,
    scopes: &SiteScopes<'_>,
) -> Result<Scope<'static>, Vec<Error>> {
    build_scope_counted(page, engine, config, scopes).map(|(scope, _)| scope)
}

/// [`build_scope`], with how many names Reuben pushed before the folder scripts and sidecar ran, which are the
/// scope's first entries.
pub(crate) fn build_scope_counted(
    page: &Page,
    engine: &ScriptEngine,
    config: &Config,
    scopes: &SiteScopes<'_>,
) -> Result<(Scope<'static>, usize), Vec<Error>> {
    let pre_block = page.pre_block(config.markdown.math);
    scope_with_toc(page, engine, config, scopes, &pre_block.toc)
}

/// [`build_scope_counted`] with the page's table of contents before blocks run already in hand.
fn scope_with_toc(
    page: &Page,
    engine: &ScriptEngine,
    config: &Config,
    scopes: &SiteScopes<'_>,
    toc: &[TocEntry],
) -> Result<(Scope<'static>, usize), Vec<Error>> {
    // Room for the names Reuben pushes, so the scope needn't grow while it pushes them.
    let mut scope = Scope::with_capacity(8);
    let mut map = page_map(page, config, toc, scopes.drafts).map_err(|e| vec![e])?;
    if let Some(instance) = &page.instance {
        map.insert(
            "collection".into(),
            instance.collection(scopes.drafts).into(),
        );
    }
    // A page that renders again after a data race holds its own copies, which `retry` reads without a race.
    let constant = |value: Dynamic| crate::script::retry::constant(value);
    scope.push_constant("page", constant(map.into()));
    scope.push_constant("site", constant(scopes.site.clone().into()));
    scopes.data.push(&mut scope);
    scope.push_constant("collections", constant(scopes.collections.clone().into()));
    scopes.taxonomies.push(&mut scope);
    if let Some(instance) = &page.instance {
        scope.push_constant("item", constant(item_of(instance, scopes)));
        scope.push_constant("item_key", constant(instance.key.clone()));
    }
    let lists = Lists {
        collections: scopes.collections,
        taxonomies: scopes.taxonomies.map(),
    };
    if let Some(value) = pager_value(page, lists, scopes.drafts) {
        scope.push_constant("pager", constant(value.into()));
    }
    crate::script::push_modules(&mut scope, &page.modules);
    let pushed = scope.len();

    // Folder scripts run outermost first, then the sidecar, each in the scope the ones before it left.
    for script in page.scripts.iter() {
        engine
            .run_folder_script(&mut scope, script, &page.source)
            .map_err(|mut e| {
                // Every page under the folder runs the script, so its errors merge into one listing them.
                e.pages = vec![page.key().owned()];
                vec![Error::new(script, ErrorKind::Script(Box::new(e)))]
            })?;
    }
    if let Some(sidecar) = &page.sidecar {
        engine
            .run_file(&mut scope, sidecar, &page.source)
            .map_err(|mut e| {
                generated_page_ran(&mut e, page);
                vec![Error::new(sidecar, ErrorKind::Script(Box::new(e)))]
            })?;
    }
    Ok((scope, pushed))
}

/// A generated page's `item`: its data item, its member's collection item, or its term as `taxonomies` lists it,
/// each a copy of its own.
fn item_of(instance: &crate::site::Instance, scopes: &SiteScopes<'_>) -> Dynamic {
    match &instance.item {
        InstanceItem::Data(value) => value.clone(),
        // A member whose item can't be built is reported on its own account.
        InstanceItem::Member(source) => scopes
            .items
            .item(source)
            .map_or(Dynamic::UNIT, |map| map.clone().into()),
        InstanceItem::Term { taxonomy, slug } => {
            crate::taxonomy::term_in(scopes.taxonomies.map(), taxonomy, slug)
                .unwrap_or(Dynamic::UNIT)
        }
    }
}

/// Names a generated or numbered page as the one that ran into `e`, so the same error from each of its source's pages
/// merges into one listing them. Every numbered page is named, the first too, as each is one of several.
fn generated_page_ran(e: &mut crate::script::ScriptError, page: &Page) {
    if page.instance.is_some() || page.pager.is_some() {
        e.pages = vec![page.key().owned()];
    }
}

/// What `render_body` produces. `scope` is for the layout, which sees sidecar and setup variables. `outputs` are the
/// blocks' outputs in block order, so a `Generated { block, .. }` node maps back to the `Markup` it came from.
pub struct RenderedBody {
    pub doc: Document,
    pub scope: Scope<'static>,
    pub outputs: Vec<Output>,
    /// The page's final table of contents, which holds every heading id on it.
    pub toc: Vec<TocEntry>,
    /// The `#fragment`s of resolved source links, to check once every page has rendered.
    pub anchors: Vec<AnchorRequest>,
}

/// Why a page didn't render. A page that failed after its links were resolved still hands over its anchor requests,
/// so the pages it links to are checked in the same run.
#[derive(Debug, Default)]
pub struct Failed {
    pub errors: Vec<Error>,
    pub anchors: Vec<AnchorRequest>,
}

impl From<Vec<Error>> for Failed {
    fn from(errors: Vec<Error>) -> Self {
        Self {
            errors,
            anchors: Vec::new(),
        }
    }
}

/// Every block's error is collected rather than stopping at the first.
pub fn render_body(
    page: &Page,
    engine: &ScriptEngine,
    config: &Config,
    scopes: &SiteScopes<'_>,
) -> Result<RenderedBody, Failed> {
    let math = config.markdown.math;
    // The page's own parse gives its toc before blocks run, so its scope needs no parse of its own. A sidecar
    // error still comes before an extraction error, as the sidecar runs first.
    let extracted = {
        let code_ranges = page.code_ranges(math);
        blocks::extract(&page.body, page.body_line, &code_ranges)
    };
    let parsed = extracted
        .as_ref()
        .ok()
        .map(|e| markdown::parse_extracted(e, page.body_line, math));
    // A toc kept from load is reused: working it out again costs a measurable rise in peak memory.
    let computed;
    let pre_block_toc: &[TocEntry] = match &page.pre_block {
        Some(kept) => &kept.toc,
        None => {
            computed = parsed
                .as_ref()
                .map_or_else(Vec::new, headings::toc_before_blocks);
            &computed
        }
    };
    let (mut scope, _) = scope_with_toc(page, engine, config, scopes, pre_block_toc)?;
    let extracted = extracted.map_err(|e| vec![Error::new(&page.source, ErrorKind::Block(e))])?;
    let mut doc = parsed.expect("an extracted body is parsed");

    let mut outputs = Vec::with_capacity(extracted.blocks.len());
    let mut errors = Vec::new();
    // A block that failed only because an include did adds no error: the include is reported once for the build.
    let mut failed = false;
    for block in &extracted.blocks {
        match engine.eval_block(&mut scope, block, &page.source, &page.source, Escape::Html) {
            Ok(out) => outputs.push(out),
            Err(mut e) => {
                failed = true;
                if !crate::script::failed_on_include() {
                    generated_page_ran(&mut e, page);
                    errors.push(Error::new(&page.source, ErrorKind::Script(Box::new(e))));
                }
                outputs.push(Output::Nothing);
            }
        }
    }
    // A failed block is spliced as `Output::Nothing`, so link and math errors on the page still surface.
    splice::splice(&mut doc, &outputs, &extracted.map.lines());
    // Ids are assigned first so a heading's slug reads its LaTeX, not the MathML's annotation. Includes are cached
    // across pages, so the ids of their headings are made unique here, per page.
    let toc = headings::assign_ids_with_includes(&mut doc, &mut outputs, false);
    let (link_problems, anchors) = links::resolve_tree(
        &mut doc,
        &page.rel,
        scopes.pages,
        &check::base_path(&config.base_url),
        page.rules.is_on(Rule::LinkTarget),
    );
    errors.extend(link_problems.into_iter().map(|(location, problem)| {
        Error::new(&page.source, ErrorKind::Link { problem, location })
    }));
    if math && let Err(math_errors) = math::render_math(&mut doc) {
        errors.extend(math_errors.into_iter().map(|(location, message)| {
            Error::new(&page.source, ErrorKind::Math { message, location })
        }));
    }
    if failed || !errors.is_empty() {
        return Err(Failed { errors, anchors });
    }

    // Constants can't be reassigned, so the layout's `page` is swapped for a copy carrying the final toc.
    if let Some(mut page_map) = scope.get_value::<Map>("page") {
        page_map.insert("toc".into(), headings::toc_array(&toc).into());
        let _ = scope.remove::<Map>("page");
        scope.push_constant("page", crate::script::retry::constant(page_map.into()));
    }
    Ok(RenderedBody {
        doc,
        scope,
        outputs,
        toc,
        anchors,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dropping code ranges that hold no opener changes nothing `extract` produces.
    #[test]
    fn kept_code_ranges_extract_like_all_of_them() {
        let bodies = [
            "a `{{ x }}` b {{ 1 }} `plain` c\n\n```\n{% y %}\n```\n\n{{ 2 }} `{` `{{` `{%`{{ 3 }}\n",
            "`a`{{ 1 }}`b`\n\n    {{ indented }}\n\n$x {{ m }}$ {{{ 4 }}}\n",
            "``{{`` {{ 5 }} `}}` `{{ unclosed",
        ];
        for body in bodies {
            for math in [false, true] {
                let all = markdown::code_ranges_with(body, math);
                let kept = code_ranges(body, math);
                assert!(kept.len() <= all.len());
                let a = blocks::extract(body, 1, &all).map(|e| (e.text, e.blocks));
                let k = blocks::extract(body, 1, &kept).map(|e| (e.text, e.blocks));
                assert_eq!(format!("{a:?}"), format!("{k:?}"), "{body}");
            }
        }
    }
}
