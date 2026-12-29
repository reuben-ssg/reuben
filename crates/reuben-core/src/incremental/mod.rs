//! Incremental rebuilds: what each page's render depends on, and re-rendering only the pages a change can affect.
//!
//! [`Incremental`] is the session `reuben serve` keeps between rebuilds. Each rebuild loads the site again, works out
//! which pages a change can reach, renders only those, and takes every other page's result and diagnostics from the
//! last rebuild. What looks across pages (collisions, collections, stylesheets, hashing, the sitemap, `_headers`,
//! `_redirects` and redirect pages, anchors and `link-target`) is worked out afresh each time from the merged
//! results, so the output and diagnostics are the ones a clean render of the same files gives.

pub(crate) mod analysis;
pub(crate) mod cache;
pub(crate) mod changes;
pub(crate) mod graph;
pub(crate) mod record;
pub(crate) mod snapshot;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use rayon::prelude::*;

use crate::assets::AssetMap;
use crate::check::Finding;
use crate::config::Config;
use crate::doc::Span;
use crate::error::Error;
use crate::frontmatter::Source;
use crate::lastmod::GitCache;
use crate::links::PageIndex;
use crate::output::{OutputIndex, check_out_dir, finish_atomic_linking, index_of, prepare_staging};
use crate::page;
use crate::scan::ScanCache;
use crate::script::bindings::ModuleSet;
use crate::site::{
    BuildReport, Done, Failure, Kept, LoadOptions, LoadReuse, Page, PageKey, PageKeyRef, PageKind,
    Pool, RenderOptions, RenderResult, Rendered, Reuse, Reusing, Site, Teardown,
};
use analysis::Unit;
use changes::{ItemChanges, Look, PagerHash, Prints};
use graph::Reads;
use record::Deps;
use snapshot::{Snapshot, config_print, defs_print};

/// What one page's last render depended on.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct PageNode {
    /// The page's own files: its source, sidecar and every `_dir.toml` that could sit above it, present or not.
    own: Vec<PathBuf>,
    draft_excluded: bool,
    deps: Deps,
    reads: Reads,
    /// The render failed, or reached a failure reported elsewhere. Such a page renders again next time.
    failed: bool,
    ids_now: bool,
    /// For a generated page, [`changes::instance_hash`] as it rendered: what it took from its item. `None` for any
    /// other page, and for an item that can't be hashed.
    item_hash: Option<u64>,
    /// For one of a paginated file's pages, the hash of the `pager` it rendered with, which holds its items. `None`
    /// for any other page.
    pager: Option<PagerHash>,
    /// The hash of the `page.terms` the page rendered with, which other pages and the term files decide; `None` on a
    /// site with no taxonomies.
    terms: Option<u64>,
}

/// What a rebuild did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RebuildStats {
    /// Pages rendered by this rebuild.
    pub rendered: usize,
    /// Pages whose last result was reused.
    pub reused: usize,
}

/// The result of one rebuild: the config, when the site loaded, and the render.
pub struct Rebuilt {
    pub config: Option<Config>,
    pub result: RenderResult,
    pub stats: RebuildStats,
    /// Which of the session's rebuilds this is, for [`Incremental::recycle`].
    generation: u64,
}

impl Rebuilt {
    /// Which of the session's rebuilds this is: a number no other rebuild of the session has. Give it to
    /// [`Incremental::recycle`] with this rebuild's findings.
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

/// Everything kept from the last rebuild.
struct State {
    /// What the last load held. A change to its config, to whether scripts can read collections, or to the code
    /// files renders everything.
    snapshot: Snapshot,
    nodes: HashMap<PageKey, PageNode>,
    results: HashMap<PageKey, Rendered>,
    /// The output folder as the last cached build wrote it. It describes the folder, not the site, so it outlives a
    /// change that renders everything.
    outputs: Option<OutputIndex>,
    /// Pages a cold build streamed into the output folder, so their results keep no text: by page, the file their
    /// HTML went to and its hash. They are never reused; `save` reads their HTML back from those files.
    staged: HashMap<PageKey, (PathBuf, u64)>,
    /// What the last render kept for the next: its findings, when it ran the `link-target` check, and its output.
    /// Not cached on disk.
    kept: Kept,
    /// The last load's content pages, for the next load to take the unchanged ones from. Not cached on disk.
    load: Option<LastLoad>,
}

/// What a load leaves for the next one.
struct LastLoad {
    /// The pages that are their file's only one. A page built from one item of a file is built again from the file
    /// by every load, so only the file's own page is offered.
    pages: Vec<Page>,
    /// [`crate::site::LoadOutcome::walk`].
    walk: u64,
    /// [`crate::site::LoadOutcome::static_walk`].
    static_walk: u64,
    /// [`crate::site::LoadOutcome::dir_sets`].
    dir_sets: HashMap<PathBuf, ModuleSet>,
    /// [`crate::site::LoadOutcome::dir_scripts`].
    dir_scripts: HashMap<PathBuf, std::sync::Arc<[PathBuf]>>,
    /// The pages left out of the build, which have no node, and their own files.
    unbuilt: Unbuilt,
}

/// The pages a rebuild left out of the build (drafts, unless the session builds them), which keep no node: each
/// one's own files, by page, and those files' prints, so the next load can take the pages whose files are unchanged.
#[derive(Default)]
struct Unbuilt {
    own: HashMap<PageKey, Vec<PathBuf>>,
    prints: Prints,
}

/// What [`Incremental::offer_pages`] gives a rebuild: the look at the nodes' files, the pages for the load, and the
/// unbuilt pages with their files looked at.
#[derive(Default)]
struct Offer {
    looked: Option<Looked>,
    reuse: Option<LoadReuse>,
    unbuilt: Option<Unbuilt>,
}

/// The session's cache folder for the site at `root`.
pub fn cache_dir(root: &Path) -> PathBuf {
    root.join(".reuben-cache")
}

/// Deletes the cache folder `cache`, or a file in its place. A missing cache is fine.
pub fn remove_cache(cache: &Path) -> std::io::Result<()> {
    let removed = match std::fs::symlink_metadata(cache) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(cache),
        Ok(_) => std::fs::remove_file(cache),
        Err(e) => Err(e),
    };
    match removed {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Parsed code files, kept between rebuilds while their content stays the same.
#[derive(Default)]
struct Parsed {
    files: HashMap<PathBuf, (u64, Option<Arc<Unit>>)>,
}

/// An incremental build session. See the module documentation.
pub struct Incremental {
    root: PathBuf,
    load: LoadOptions,
    render: RenderOptions,
    state: Option<State>,
    prints: Prints,
    parsed: Parsed,
    /// Scans of the site's code for the `missing-field` check, kept while each file's text stays the same.
    scans: ScanCache,
    /// Panic part way through the next rebuild, for tests of what a panic leaves behind.
    panic_next: bool,
    /// What happens to each rebuild's loaded site and render state once it is done with.
    teardown: Teardown,
    /// Counts of the work over every page that rebuilds did, for tests that check it is skipped.
    #[cfg(test)]
    work: Work,
    /// Runs once in the next rebuild, between the look at the files and the load, for tests of a save in between.
    #[cfg(test)]
    between_look_and_load: Option<Box<dyn FnOnce() + Send>>,
    /// The git state the sitemap's dates come from, read again only when it may have changed.
    git: GitCache,
    /// The last successful rebuild's page findings, handed back by [`Incremental::recycle`] for the next rebuild to
    /// splice into. Taken by every rebuild, so a list never outlives the rebuild after the one it came from.
    recycled: Option<Vec<Finding>>,
    /// The generation of the last rebuild, when it left a link cache and [`Incremental::recycle`] has not yet taken
    /// its findings.
    recyclable: Option<u64>,
    /// The generation of the last rebuild started; each rebuild takes the next one.
    generation: u64,
    /// The `--jobs` threads every rebuild and save runs on, started once: threads started for each rebuild would
    /// each get an allocator arena of their own, which keeps what the rebuild freed.
    pool: Arc<Pool>,
}

/// How often the session did work that goes over every page, kept for tests.
#[cfg(test)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Work {
    /// Rebuilds that pruned the prints and parses to the files some node still names.
    retains: usize,
    /// Pages whose links were checked against the output keys.
    links_checked: usize,
    /// Pages whose part of the sorted findings was worked out rather than kept.
    findings_worked: usize,
    /// Pages whose output entries were written rather than kept.
    entries_written: usize,
    /// Files looked at against their prints.
    files_looked: usize,
    /// Files looked at a second time, after the load, because the load read them.
    files_relooked: usize,
    /// Content pages read from their files by a rebuild's load, and taken from the last load instead.
    pages_read: usize,
    pages_reused: usize,
}

impl Incremental {
    pub fn new(root: &Path, load: LoadOptions, render: RenderOptions) -> Self {
        let pool = Arc::new(Pool::new(render.jobs));
        Self {
            root: root.to_path_buf(),
            load,
            render,
            state: None,
            prints: Prints::default(),
            parsed: Parsed::default(),
            scans: ScanCache::new(),
            panic_next: false,
            teardown: Teardown::Drop,
            #[cfg(test)]
            work: Work::default(),
            #[cfg(test)]
            between_look_and_load: None,
            git: GitCache::default(),
            recycled: None,
            recyclable: None,
            generation: 0,
            pool,
        }
    }

    /// Makes this session leave each loaded site and the render's working state for the operating system to reclaim
    /// at exit instead of freeing them, as [`Site::load_and_build_for_exit`] does. Only for a process that exits as
    /// soon as it is done with the session, such as `reuben build`; a process that goes on running never gets that
    /// memory back.
    pub fn for_exit(mut self) -> Self {
        self.teardown = Teardown::Leave;
        self
    }

    /// A session that starts from the cache in `cache` when it matches this run, and empty otherwise.
    pub fn warm(root: &Path, load: LoadOptions, render: RenderOptions, cache: &Path) -> Self {
        let mut session = Self::new(root, load, render);
        if let Some(loaded) = cache::read(cache) {
            let expected = session.header(loaded.header.config);
            if loaded.header == expected {
                session.state = Some(loaded.state);
                session.prints = loaded.prints;
            }
        }
        session
    }

    /// Writes the session to `cache`. Ok(false) when there is nothing to save (no rebuild yet, or the last
    /// cold build failed).
    pub fn save(&self, cache: &Path) -> std::io::Result<bool> {
        let Some(state) = &self.state else {
            return Ok(false);
        };
        let staged = self.pool.install(|| staged_html(&state.staged));
        cache::write(
            cache,
            &self.header(state.snapshot.config),
            state,
            &staged,
            &self.prints,
        )?;
        Ok(true)
    }

    /// Builds into `out` with the atomic swap. With no state (a new session, or a cache that didn't match), every
    /// page renders and streams into staging as `Site::build` does, while recording. With state, it renders what
    /// changed in memory, then stages each generated file as a hard link to the same file in `out` when it is
    /// unchanged, and writes it otherwise.
    ///
    /// A cold build that fails keeps nothing, since the pages it staged are gone with the staging folder. A warm one
    /// that fails keeps its results, which are in memory.
    pub fn build(&mut self, out: &Path) -> Result<BuildReport, Failure> {
        let cold = self.state.is_none();
        let pool = Arc::clone(&self.pool);
        // In `Site::build`'s order, so a cached build fails with the same errors as a clean one.
        let staging = check_out_dir(out).and_then(|()| prepare_staging(out));
        let stage = staging.as_deref().ok().filter(|_| cold);
        let (rebuilt, staged) = self.run(&BTreeSet::new(), stage, &pool);
        let result = match (rebuilt.result, staging) {
            // As `Site::load_and_build`, which never gets as far as the output folder.
            (Err(failure), staging) if rebuilt.config.is_none() => {
                if let Ok(dir) = staging {
                    let _ = std::fs::remove_dir_all(dir);
                }
                Err(failure)
            }
            (Ok((output, mut report)), Ok(staging)) => {
                let state = self
                    .state
                    .as_mut()
                    .expect("a rebuild that loaded keeps its state");
                let index = state.outputs.as_ref();
                let left = pool
                    .install(|| finish_atomic_linking(&output, out, &staging, index))
                    .map_err(|errors| Failure {
                        errors,
                        findings: report.findings.clone(),
                        warnings: report.warnings.clone(),
                    });
                let built = left.map(|(left, swapped)| {
                    let hashes: HashMap<PathBuf, u64> =
                        staged.iter().map(|(_, rel, h)| (rel.clone(), *h)).collect();
                    state.outputs = Some(pool.install(|| index_of(&output, out, &hashes, swapped)));
                    state.staged.extend(
                        staged
                            .into_iter()
                            .map(|(key, rel, hash)| (key, (out.join(rel), hash))),
                    );
                    report.warnings.extend(left.iter().map(ToString::to_string));
                    report
                });
                self.teardown.finish(output);
                built
            }
            (Ok((_, report)), Err(e)) => Err(Failure {
                errors: vec![e],
                findings: report.findings,
                warnings: report.warnings,
            }),
            (Err(mut failure), staging) => {
                match staging {
                    Ok(dir) => {
                        let _ = std::fs::remove_dir_all(dir);
                    }
                    Err(e) => failure.errors.push(e),
                }
                Error::sort(&mut failure.errors);
                Err(failure)
            }
        };
        if cold && result.is_err() {
            self.state = None;
        }
        if result.is_err() {
            self.recyclable = None;
        }
        result
    }

    /// This session's cache header, for a site whose config prints as `config`.
    fn header(&self, config: u64) -> cache::Header {
        cache::Header::new(
            &self.root,
            self.load.envs.clone(),
            self.render.drafts,
            config,
        )
    }

    /// Makes the next rebuild panic after it has compared the site, before it renders.
    #[doc(hidden)]
    pub fn panic_next_rebuild(&mut self) {
        self.panic_next = true;
    }

    /// Forgets everything, so the next rebuild renders every page. For a rebuild that panicked, which may have
    /// left the session half updated.
    pub fn reset(&mut self) {
        self.state = None;
        self.prints = Prints::default();
        self.parsed = Parsed::default();
        self.scans = ScanCache::new();
        self.git = GitCache::default();
        self.recycled = None;
        self.recyclable = None;
    }

    /// Hands back the findings of the most recent successful rebuild (its report's `findings`, with
    /// [`Rebuilt::generation`]) once the caller is done with them, so the next rebuild can splice its changes into
    /// them rather than keep a copy of its own, as `serve` does after printing each report. Only the latest rebuild's
    /// list is taken, once: a list of an earlier rebuild or of a failed one, a second list for one rebuild, or one
    /// whose count of page findings isn't the rebuild's is dropped, and the next rebuild works out every page's
    /// findings, as it does when this is never called.
    pub fn recycle(&mut self, generation: u64, mut findings: Vec<Finding>) {
        if self.recyclable != Some(generation) {
            return;
        }
        self.recyclable = None;
        let Some(links) = self.state.as_ref().and_then(|s| s.kept.links.as_ref()) else {
            return;
        };
        // The script findings, which only `scan::site_findings` makes, join the pages' list after it is kept, and
        // the rest of the report's list is that list in its order, since the merge sort is stable.
        findings.retain(|f| !crate::config::LINT_RULES.contains(&f.rule));
        if findings.len() == links.len {
            self.recycled = Some(findings);
        }
    }

    /// Loads the site and renders what changed since the last rebuild. `reported` are the paths the watcher saw
    /// change; their content is compared even when their size and time look the same. Other files are compared by
    /// size and time first, so a rescan after missed events needs nothing more.
    pub fn rebuild(&mut self, reported: &BTreeSet<PathBuf>) -> Rebuilt {
        let pool = Arc::clone(&self.pool);
        self.run(reported, None, &pool).0
    }

    /// [`Incremental::rebuild`] on `pool`, a pool of `--jobs` threads for the load, the render and the analysis, as
    /// a clean build has. With a `stage`, pages stream into it as `Site::build` writes them; each one staged comes
    /// back with its output path and the hash of its HTML.
    fn run(
        &mut self,
        reported: &BTreeSet<PathBuf>,
        stage: Option<&Path>,
        pool: &Pool,
    ) -> (Rebuilt, Vec<(PageKey, PathBuf, u64)>) {
        // The watcher reports canonical paths; pages name their files under the root as given.
        let reported = self.as_given(reported);
        let reported = &reported;
        // Taken until the rebuild finishes, so a panic part way leaves a session that renders everything next time.
        let mut previous = self.state.take();
        // A list handed back since the last rebuild is that rebuild's; any other was never taken.
        let recycled = self.recycled.take();
        self.recyclable = None;
        self.generation += 1;
        let generation = self.generation;
        // Before the load reads any file: a file saved after this may have been read either side of the save.
        let started = std::time::SystemTime::now();
        let Offer {
            looked,
            reuse,
            unbuilt: last_unbuilt,
        } = match previous.as_mut() {
            Some(state) => self.offer_pages(state, reported, pool),
            None => Offer::default(),
        };
        #[cfg(test)]
        if let Some(hook) = self.between_look_and_load.take() {
            hook();
        }
        let (root, load) = (&self.root, &self.load);
        let loaded = pool.install(|| Site::load_reusing(root, load, reuse));
        let (mut site, outcome) = match loaded {
            Ok(loaded) => loaded,
            Err(errors) => {
                // The pages offered went with the failed load; the next load reads every page. The last render's
                // link cache stays, and so does the list handed back for it.
                self.state = previous;
                self.recycled = recycled;
                let rebuilt = Rebuilt {
                    config: None,
                    result: Err(pool.with_error(errors).into()),
                    stats: RebuildStats::default(),
                    generation,
                };
                return (rebuilt, Vec::new());
            }
        };
        let code_files = code_files(&site);
        let config_hash = config_print(&site.config);
        let mut outputs = None;
        let previous = previous.and_then(|mut p| {
            outputs = p.outputs.take();
            // A snapshot with no hash for a taxonomy whose terms are read, as a cache written without them has, can't
            // tell which terms changed.
            let same = p.snapshot.config == config_hash
                && p.snapshot.items_read == site.items_read
                && p.snapshot.taxonomies.len() == site.items_read.taxonomies.len()
                && p.snapshot.collections == defs_print(&site.collections)
                && p.snapshot.code_files == code_files;
            same.then_some(p)
        });
        if previous.is_none() {
            // Every page renders and is printed and parsed afresh; nothing from before may linger, a parse made
            // with other `[markdown]` settings included.
            self.prints = Prints::default();
            self.parsed = Parsed::default();
            self.scans = ScanCache::new();
        }
        #[cfg(test)]
        {
            self.work.pages_read += outcome.read;
            self.work.pages_reused += outcome.reused;
        }
        #[cfg(test)]
        if outcome.reused > 0
            && let Ok(fresh) = Site::load_with(&self.root, &self.load)
        {
            assert_eq!(
                format!("{:?}", (&site.pages, &site.load_errors)),
                format!("{:?}", (&fresh.pages, &fresh.load_errors)),
                "a load taking pages from the last one gives what a fresh load gives"
            );
        }
        let index = Arc::new(site.page_index(self.render.drafts));
        let mut plan = match &previous {
            Some(state) => {
                // The pages the load read, after the look, are looked at again, as one of their files may have
                // changed since: every page when it took none, and otherwise the ones it wasn't offered or refused.
                let looked = looked.map(|mut looked| {
                    let mut again: Vec<&Path> = site
                        .pages
                        .iter()
                        .filter_map(|p| Some((p, state.nodes.get(p.key().view())?)))
                        .filter(|(p, node)| {
                            outcome.reused == 0
                                || outcome.refused.contains(p.key().view())
                                || !offerable(&node.own, &looked.changed)
                        })
                        .flat_map(|(_, node)| node.own.iter().map(PathBuf::as_path))
                        .collect();
                    // The load compiled the modules the pages bind, so a module saved since the look is compiled
                    // new while the plan would see it unchanged.
                    let registry = site.engine.module_registry();
                    again.extend(
                        state
                            .nodes
                            .values()
                            .flat_map(|node| &node.deps.files)
                            .filter(|f| registry.is_module(f))
                            .map(PathBuf::as_path),
                    );
                    looked.again(&self.prints, again, reported, pool);
                    #[cfg(test)]
                    {
                        self.work.files_relooked += looked.relooked;
                    }
                    looked
                });
                self.plan(state, &site, reported, &index, pool, looked)
            }
            None => Plan::everything(),
        };
        if std::mem::take(&mut self.panic_next) {
            panic!("rebuild panicked on request");
        }
        let mut previous = previous;
        let last_kept = previous
            .as_mut()
            .map(|s| std::mem::take(&mut s.kept))
            .unwrap_or_default();
        let (empty_nodes, empty_staged) = (HashMap::new(), HashMap::new());
        let reuser = Reuser {
            plan: &plan,
            nodes: previous.as_ref().map_or(&empty_nodes, |s| &s.nodes),
            results: previous.as_ref().map(|s| &s.results),
            staged: previous.as_ref().map_or(&empty_staged, |s| &s.staged),
            index: &index,
        };
        let (result, done, kept) = site.render_reusing_on(
            &self.render,
            pool,
            stage,
            self.teardown,
            Reusing {
                reuse: &reuser,
                scans: &self.scans,
                kept: last_kept,
                findings: recycled,
                git: &self.git,
                index: Some(Arc::clone(&index)),
            },
        );
        #[cfg(test)]
        {
            if let Some(links) = &kept.links {
                self.work.links_checked += links.checked;
                self.work.findings_worked += links.worked;
            }
            if let Some(output) = &kept.output {
                self.work.entries_written += output.written;
            }
        }
        // Only a render with no errors leaves a link cache, so a failure's findings are never taken.
        self.recyclable = kept.links.is_some().then_some(generation);
        let built: HashSet<PageKeyRef<'_>> = site
            .pages
            .iter()
            .filter(|p| self.render.drafts || !p.draft_excluded)
            .map(Page::key)
            .collect();
        // Counted as `build` counts pages written: a CSS partial renders, but only into the stylesheets that import it.
        let partials: HashSet<PageKeyRef<'_>> = site
            .pages
            .iter()
            .filter(|p| crate::css::is_partial_css(&p.route.file))
            .map(Page::key)
            .collect();
        // A generator is in the build, so it keeps a node, but it renders nothing, so it isn't counted.
        let generators: HashSet<PageKeyRef<'_>> = site
            .pages
            .iter()
            .filter(|p| p.generator.is_some())
            .map(Page::key)
            .collect();
        let pages = built
            .iter()
            .filter(|k| !partials.contains(*k) && !generators.contains(*k))
            .count();
        let rendered = done
            .iter()
            .filter(|d| {
                let key = d.key.borrowed();
                built.contains(&key) && !partials.contains(&key)
            })
            .count();
        let stats = RebuildStats {
            rendered,
            reused: pages.saturating_sub(rendered),
        };
        let (prev_snapshot, mut nodes, mut results, mut prev_staged) = match previous {
            Some(state) => (
                Some(state.snapshot),
                state.nodes,
                state.results,
                state.staged,
            ),
            None => (None, HashMap::new(), HashMap::new(), HashMap::new()),
        };
        let snapshot_was_kept = prev_snapshot.is_some();
        let planned = plan.terms.take();
        let recompute = (!plan.all).then_some(&plan.candidates);
        let (snapshot, terms) = Snapshot::next(
            &site,
            code_files,
            self.render.drafts,
            prev_snapshot,
            recompute.map(|r| (r, planned)),
            &index,
        );
        let mut staged = Vec::new();
        // Whether every file a node names is one a node named before, so no print or parse can have lost its last
        // user: no page joined or left the build, and every page that rendered names the files it named last time.
        let mut same_files = snapshot_was_kept;
        for (key, node, rendered, written) in self.record(&site, &terms, done, started, pool) {
            match rendered {
                Some(r) => results.insert(key.clone(), r),
                None => results.remove(&key),
            };
            // Rendered again, so its result now holds its text, or it failed.
            prev_staged.remove(&key);
            if let Some((rel, hash)) = written {
                staged.push((key.clone(), rel, hash));
            }
            same_files &= nodes
                .get(&key)
                .is_some_and(|prev| prev.own == node.own && prev.deps.files == node.deps.files);
            nodes.insert(key, node);
        }
        // A generator in the build never renders, so its node holds only its own files, for the next load to see
        // whether it can take the generator as it is. A new node's files are printed now, as a rendered page's are.
        for page in site
            .pages
            .iter()
            .filter(|p| p.generator.is_some() && built.contains(&p.key()))
        {
            let node = PageNode {
                own: own_files(&site, page),
                draft_excluded: page.draft_excluded,
                deps: Deps::default(),
                reads: Reads::nothing(),
                failed: false,
                ids_now: false,
                item_hash: None,
                pager: None,
                terms: None,
            };
            let key = page.key();
            let same = nodes
                .get(key.view())
                .is_some_and(|prev| prev.own == node.own && prev.deps.files == node.deps.files);
            if !same {
                same_files = false;
                for file in &node.own {
                    self.prints.take(file, started);
                }
            }
            // It may have rendered as a page of its own last time.
            results.remove(key.view());
            prev_staged.remove(key.view());
            nodes.insert(key.owned(), node);
        }
        // Only pages in this build keep their nodes; a page that left it renders afresh when it comes back. Results
        // and staged pages are only ever kept for pages with nodes, so they lose something only when nodes do.
        let before = nodes.len();
        nodes.retain(|k, _| built.contains(&k.borrowed()));
        if nodes.len() != before {
            same_files = false;
            results.retain(|k, _| built.contains(&k.borrowed()));
            prev_staged.retain(|k, _| built.contains(&k.borrowed()));
        }
        if !same_files {
            #[cfg(test)]
            {
                self.work.retains += 1;
            }
            let keep: HashSet<&Path> = nodes
                .values()
                .flat_map(|n| n.own.iter().chain(&n.deps.files))
                .map(PathBuf::as_path)
                .collect();
            self.prints.retain(&keep);
            self.parsed.files.retain(|f, _| keep.contains(f.as_path()));
        }
        let unbuilt = unbuilt_after(&site, &built, last_unbuilt, started);
        let config = site.config.clone();
        let mut pages = std::mem::take(&mut site.pages);
        pages.retain(|p| !p.is_derived());
        let load = LastLoad {
            pages,
            walk: outcome.walk,
            static_walk: outcome.static_walk,
            dir_sets: outcome.dir_sets,
            dir_scripts: outcome.dir_scripts,
            unbuilt,
        };
        self.teardown.finish(site);
        self.state = Some(State {
            snapshot,
            nodes,
            results,
            outputs,
            staged: prev_staged,
            kept,
            load: Some(load),
        });
        let rebuilt = Rebuilt {
            config: Some(config),
            result,
            stats,
            generation,
        };
        (rebuilt, staged)
    }

    /// `paths` both as reported and under the root as given, where they're under the canonical root.
    fn as_given(&self, paths: &BTreeSet<PathBuf>) -> BTreeSet<PathBuf> {
        let real = self.root.canonicalize().ok();
        let mut out = paths.clone();
        if let Some(real) = real {
            out.extend(
                paths
                    .iter()
                    .filter_map(|p| p.strip_prefix(&real).ok())
                    .map(|rest| self.root.join(rest)),
            );
        }
        out
    }

    /// Before a load: looks at every file the last rebuild's nodes name and every own file of the pages it left out
    /// of the build, and offers the load each page of the last load whose own files are unchanged. Nothing is offered
    /// when a `_dir.toml` changed, and nothing is looked at when the last load left nothing.
    fn offer_pages(
        &mut self,
        state: &mut State,
        reported: &BTreeSet<PathBuf>,
        pool: &Pool,
    ) -> Offer {
        let Some(last) = state.load.take() else {
            return Offer::default();
        };
        let looked = Looked::new(&self.prints, &state.nodes, reported, pool);
        let mut unbuilt = last.unbuilt;
        let (unbuilt_changed, _unbuilt_looked) = unbuilt.look(reported);
        #[cfg(test)]
        {
            self.work.files_looked += looked.files + _unbuilt_looked;
        }
        if looked.dir_file_changed() || unbuilt_changed.iter().any(|f| is_dir_file(f)) {
            return Offer {
                looked: Some(looked),
                reuse: None,
                unbuilt: Some(unbuilt),
            };
        }
        let pages = last
            .pages
            .into_iter()
            .filter(|p| match state.nodes.get(p.key().view()) {
                Some(node) => offerable(&node.own, &looked.changed),
                None => unbuilt
                    .own
                    .get(p.key().view())
                    .is_some_and(|own| offerable(own, &unbuilt_changed)),
            })
            .map(|p| (p.source.clone(), p))
            .collect();
        let reuse = LoadReuse {
            config: state.snapshot.config,
            walk: last.walk,
            static_walk: last.static_walk,
            dir_sets: last.dir_sets,
            dir_scripts: last.dir_scripts,
            pages,
        };
        Offer {
            looked: Some(looked),
            reuse: Some(reuse),
            unbuilt: Some(unbuilt),
        }
    }

    /// Which pages must render, comparing `site` with the last rebuild's. Every file a node names is looked at
    /// once, on `pool`, unless `looked` already did so.
    #[allow(clippy::too_many_arguments)]
    fn plan(
        &mut self,
        state: &State,
        site: &Site,
        reported: &BTreeSet<PathBuf>,
        index: &PageIndex,
        pool: &Pool,
        looked: Option<Looked>,
    ) -> Plan {
        let drafts = self.render.drafts;
        let looked = looked.unwrap_or_else(|| {
            let looked = Looked::new(&self.prints, &state.nodes, reported, pool);
            #[cfg(test)]
            {
                self.work.files_looked += looked.files;
            }
            looked
        });
        let changed_files = looked.keep(&mut self.prints);
        let changed = |path: &Path| changed_files.contains(path);
        // Pages whose own files changed, that are new, or whose draft state changed. Only their items can differ.
        // Each page comes with its node and its entry in the last snapshot.
        let firsts: Vec<(Option<&PageNode>, bool, Option<&snapshot::SnapPage>)> =
            pool.install(|| {
                site.pages
                    .par_iter()
                    .map(|page| {
                        let node = state.nodes.get(page.key().view());
                        // A generator never renders and has no snapshot entry; a change to its own files reaches the
                        // pages it makes through theirs.
                        if page.generator.is_some() {
                            return (node, false, None);
                        }
                        // A page's terms come from its own files, but their names and URLs from other pages, so a page
                        // whose `page.terms` changed is one whose item may differ.
                        let own_changed = match node {
                            Some(node) => {
                                !own_files_are(site, page, &node.own)
                                    || node.draft_excluded != page.draft_excluded
                                    || node.own.iter().any(|f| changed(f))
                                    || node.terms != terms_hash(page, drafts)
                            }
                            None => true,
                        };
                        let prev = state.snapshot.pages.get(page.key().view());
                        let prev_differs =
                            prev.is_none_or(|prev| prev.draft_excluded != page.draft_excluded);
                        (node, own_changed || prev_differs, prev)
                    })
                    .collect()
            });
        let mut dirty = HashSet::new();
        let mut candidates = BTreeSet::new();
        for (page, (_, candidate, _)) in site.pages.iter().zip(&firsts) {
            if *candidate {
                candidates.insert(page.key().owned());
                dirty.insert(page.key().owned());
            }
        }
        // Pages are distinct, so when as many have a snapshot entry as there are entries, none is gone. A page that
        // became a generator is gone, as generators have no entry.
        let known = firsts.iter().filter(|(_, _, prev)| prev.is_some()).count();
        if known != state.snapshot.pages.len() {
            let new_keys: HashSet<PageKeyRef<'_>> = site
                .pages
                .iter()
                .filter(|p| p.generator.is_none())
                .map(Page::key)
                .collect();
            for key in state.snapshot.pages.keys() {
                if !new_keys.contains(&key.borrowed()) {
                    candidates.insert(key.clone());
                }
            }
        }
        let items = if site.items_read.any() {
            changes::item_changes(&state.snapshot, site, &candidates, drafts)
        } else {
            ItemChanges::default()
        };
        let data = changes::changed_data_keys(&state.snapshot.data, &site.data.value);
        let urls_changed = !index.has_entries(&state.snapshot.index);
        // A member's item comes only from its own files, so only a candidate's can differ from the last snapshot's.
        // Built when the first page made from a member asks, as most sites have none.
        let changed_members: OnceLock<HashMap<&Path, &Page>> = OnceLock::new();
        let changed_member = |source: &Path| {
            changed_members
                .get_or_init(|| {
                    site.pages
                        .iter()
                        .filter(|p| !p.is_derived() && candidates.contains(p.key().view()))
                        .map(|p| (p.source.as_path(), p))
                        .collect()
                })
                .get(source)
                .copied()
        };
        let member_hash = |source: &Path| match changed_member(source) {
            Some(page) => changes::item_hashes(site, page, drafts)
                .as_ref()
                .and_then(changes::item_hash),
            None => {
                let key = PageKeyRef {
                    source,
                    instance: None,
                };
                let prev = state.snapshot.pages.get(key.view())?;
                prev.item.as_ref().and_then(changes::item_hash)
            }
        };
        // Every term of a taxonomy whose terms are read, from the items of the pages that carry it, which only a
        // candidate's can have changed, as only a candidate's snapshot entry can differ. Each candidate's item is
        // made once, here, and the snapshot takes its hash.
        let terms = (!site.items_read.taxonomies.is_empty()).then(|| {
            // A page of the site is a candidate when `firsts` says so, and has the snapshot entry `firsts` found for
            // its key in this rebuild, so neither is looked up again by key.
            let fresh: HashMap<PathBuf, Option<u64>> = site
                .pages
                .iter()
                .zip(&firsts)
                .filter(|(p, (_, candidate, _))| *candidate && site.items_read.carried(p))
                .map(|(p, _)| (p.source.clone(), changes::carried_hash(site, p, drafts)))
                .collect();
            let mut terms =
                changes::TermHashes::of(site, drafts, |at, page| match fresh.get(&page.source) {
                    Some(hash) => *hash,
                    None => firsts[at].2?.carried,
                });
            terms.fresh = fresh;
            terms
        });
        let prev_terms = &state.snapshot.taxonomies;
        let any_taxonomy_changed = terms.as_ref().is_some_and(|t| t.any_changed(prev_terms));
        let taxonomy_changed =
            |name: &str| terms.as_ref().is_none_or(|t| t.changed(prev_terms, name));
        let term_hash =
            |taxonomy: &str, slug: &str| terms.as_ref().and_then(|t| t.term(taxonomy, slug));
        // A paginated file's page renders again when its `pager` changes. A list of data has its items at load, so
        // its pager is compared now, when the data changed, which alone can change it; a list of a collection has
        // them only once the render builds the collections, so a page whose collection may have changed waits for
        // that, unless something else renders it anyway. Any change to an item, to membership or to which fields
        // items have may move the list, as may a draft that left or joined the build, which makes its item come or go.
        // A list of a taxonomy's terms, too, is built by the render, so a page of one waits when a term of that
        // taxonomy may have changed.
        let collections_changed = items.membership || items.presence || !items.fields.is_empty();
        // A page with no node is a candidate, so every page left has one.
        let renders: Vec<(bool, bool)> = pool.install(|| {
            site.pages
                .par_iter()
                .zip(&firsts)
                .map(|(page, (node, candidate, _))| {
                    let Some(node) = node.filter(|_| !candidate) else {
                        return (false, false);
                    };
                    let reads = &node.reads;
                    let pager = page.pager.as_ref().map(|p| &p.set.spec.from);
                    let render = node.failed
                        || (matches!(pager, Some(Source::Data(_)))
                            && !data.is_empty()
                            && PagerHash::changed(
                                node.pager,
                                page::pager_hash(page, page::Lists::none(), drafts),
                                reads.pager_total,
                            ))
                        || (page.instance.is_some()
                            && changes::hash_changed(
                                node.item_hash,
                                changes::instance_hash(
                                    page,
                                    reads.item_key,
                                    drafts,
                                    member_hash,
                                    term_hash,
                                ),
                            ))
                        || (reads.taxonomies && any_taxonomy_changed)
                        || node.deps.files.iter().any(|f| changed(f))
                        || (node.deps.by_url && urls_changed)
                        || reads.data.touches(data.iter())
                        || (reads.collections
                            && (items.membership
                                || reads.fields.touches(items.fields.iter())
                                || (reads.presence && items.presence)));
                    let pending = !render
                        && match pager {
                            Some(Source::Collection(_)) => collections_changed,
                            Some(Source::Taxonomy(name)) => taxonomy_changed(name),
                            _ => false,
                        };
                    (render, pending)
                })
                .collect()
        });
        let mut pager_pending = HashSet::new();
        for (page, (render, pending)) in site.pages.iter().zip(renders) {
            if render {
                dirty.insert(page.key().owned());
            } else if pending {
                pager_pending.insert(page.key().owned());
            }
        }
        Plan {
            all: false,
            dirty,
            pager_pending,
            candidates,
            terms,
        }
    }

    /// Analyses each page that rendered and builds its node, `terms` being the terms as the render had them. A page
    /// written to the stage comes with its output path and the hash of its HTML.
    #[allow(clippy::type_complexity)]
    fn record(
        &mut self,
        site: &Site,
        terms: &changes::TermHashes,
        done: Vec<Done>,
        started: std::time::SystemTime,
        pool: &Pool,
    ) -> Vec<(PageKey, PageNode, Option<Rendered>, Option<(PathBuf, u64)>)> {
        let pages: HashMap<PageKeyRef<'_>, &Page> =
            site.pages.iter().map(|p| (p.key(), p)).collect();
        let registry = site.engine.module_registry();
        let drafts = self.render.drafts;
        let mut done: Vec<(Done, &Page)> = done
            .into_iter()
            .filter_map(|d| {
                let page = *pages.get(&d.key.borrowed())?;
                Some((d, page))
            })
            .collect();
        // Modules come with the modules they import.
        for (d, _) in &mut done {
            let modules: Vec<PathBuf> = d
                .deps
                .files
                .iter()
                .filter(|f| registry.is_module(f))
                .cloned()
                .collect();
            d.deps.files.extend(registry.import_closure(modules));
        }
        // Every file a rendered page used is printed afresh, racy if it changed after the render began, and every
        // code file is parsed once for all the pages that used it.
        let shared: BTreeSet<PathBuf> = done
            .iter()
            .flat_map(|(d, p)| d.deps.files.iter().cloned().chain(p.sidecar.clone()))
            .collect();
        for file in &shared {
            self.prints.take(file, started);
            self.parsed.load(site, file);
        }
        for (_, page) in &done {
            for file in own_files(site, page) {
                self.prints.take(&file, started);
            }
        }
        let parsed = &self.parsed;
        pool.install(|| {
            done.into_par_iter()
                .map(|(d, page)| {
                    let mut reads = analyse_page(site, page, &d.deps, parsed);
                    // Only the `missing-field` scan reads the sites, and it analyses the code itself.
                    reads.receivers.clear();
                    // A colliding page's output file may hold another file's bytes, which must never be cached as
                    // its HTML; it renders again next time instead.
                    // Defensive: a collision fails a cold build today, so nothing it staged is kept anyway.
                    let collided = d.staged.is_some() && d.ids_now;
                    let failed = d.result.is_none() || d.deps.failed || collided;
                    let result = d.result.filter(|_| !collided);
                    let written = d
                        .staged
                        .filter(|_| !collided)
                        .map(|hash| (page.route.file.clone(), hash));
                    let item_hash = changes::instance_hash(
                        page,
                        reads.item_key,
                        drafts,
                        |source| {
                            let member = pages.get(&PageKeyRef {
                                source,
                                instance: None,
                            })?;
                            changes::item_hashes(site, member, drafts)
                                .as_ref()
                                .and_then(changes::item_hash)
                        },
                        |taxonomy, slug| terms.term(taxonomy, slug),
                    );
                    let node = PageNode {
                        own: own_files(site, page),
                        draft_excluded: page.draft_excluded,
                        deps: d.deps,
                        reads,
                        failed,
                        ids_now: d.ids_now,
                        item_hash,
                        pager: d.pager,
                        terms: terms_hash(page, drafts),
                    };
                    (d.key, node, result, written)
                })
                .collect()
        })
    }
}

/// Each staged page's HTML, read back from the file it was written to, by page. `None` when the file can't be read
/// or no longer holds what was written.
fn staged_html(staged: &HashMap<PageKey, (PathBuf, u64)>) -> HashMap<&PageKey, Option<String>> {
    staged
        .par_iter()
        .map(|(key, (file, hash))| {
            let html = std::fs::read(file)
                .ok()
                .filter(|bytes| xxhash_rust::xxh3::xxh3_64(bytes) == *hash)
                .and_then(|bytes| String::from_utf8(bytes).ok());
            (key, html)
        })
        .collect()
}

/// The hash of `page.terms` on `page` in a build with or without `drafts`; `None` on a site with no taxonomies.
fn terms_hash(page: &Page, drafts: bool) -> Option<u64> {
    page.terms.as_ref().map(|t| t.hash(drafts))
}

/// A page's own files: its source, its sidecar if any, and the `_dir.toml` of every folder above it, which may or may
/// not exist.
fn own_files(site: &Site, page: &Page) -> Vec<PathBuf> {
    let mut files = vec![page.source.clone()];
    files.extend(page.sidecar.clone());
    if !page.from_static {
        let mut dir = site.root.join("content");
        files.push(dir.join("_dir.toml"));
        if let Some(parent) = page.rel.parent() {
            for part in parent.components() {
                dir.push(part);
                files.push(dir.join("_dir.toml"));
            }
        }
    }
    // A page's folder scripts can change while every `_dir.toml` stays the same, when a script it names comes or goes.
    files.extend(page.scripts.iter().cloned());
    files
}

/// Whether `own` is [`own_files`] of `page`, without building that list. For one source under one root, only the
/// sidecar and the folder scripts can differ: the source comes first, then the sidecar if any, then a `_dir.toml` for
/// each folder above a page under `content/`, then the folder scripts.
fn own_files_are(site: &Site, page: &Page, own: &[PathBuf]) -> bool {
    let folders = match page.from_static {
        true => 0,
        false => 1 + page.rel.parent().map_or(0, |p| p.components().count()),
    };
    let scripts = page.scripts.len();
    let same = own.first() == Some(&page.source)
        && own.len() == 1 + usize::from(page.sidecar.is_some()) + folders + scripts
        && page.sidecar.as_ref().is_none_or(|s| own.get(1) == Some(s))
        && own[own.len() - scripts..] == page.scripts[..];
    debug_assert_eq!(
        same,
        own == own_files(site, page),
        "{}",
        page.source.display()
    );
    same
}

/// Whether a load may take a page, as the last load gave it, in place of reading it again: none of the files it was
/// loaded from, `own` (its source, its sidecar, under `content/` each `_dir.toml` over it, and its folder scripts), is in
/// `changed`.
/// Every class of page qualifies, since the load checks the rest before it takes one: the config, the files the
/// walks of `content/` and `static/` find, and the modules every `_dir.toml` binds must be as they were, and a page
/// whose front matter binds modules must resolve its names to the same files again. Whether a page is a draft is
/// worked out afresh by every load, from the pages it holds.
fn offerable(own: &[PathBuf], changed: &HashSet<PathBuf>) -> bool {
    !own.iter().any(|f| changed.contains(f))
}

/// Whether `path` is a `_dir.toml`.
fn is_dir_file(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n == "_dir.toml")
}

impl Unbuilt {
    /// Looks at every own file once, keeping what is seen in place of the print. Returns the files that changed and
    /// how many were looked at.
    fn look(&mut self, reported: &BTreeSet<PathBuf>) -> (HashSet<PathBuf>, usize) {
        let files: HashSet<&PathBuf> = self.own.values().flatten().collect();
        let mut changed = HashSet::new();
        for &file in &files {
            let look = self.prints.look(file, reported.contains(file));
            if look.changed {
                changed.insert(file.clone());
            }
            self.prints.apply(file, look);
        }
        (changed, files.len())
    }
}

/// The pages of `site` left out of the build (not in `built`), with their own files' prints. A page whose own files
/// are those `last` looked at, before the load read it, keeps what that look saw: a print from before the read, which
/// a later edit can only make differ. Any other page's files are printed now, as a rendered page's are, racy if they
/// changed after `started`.
fn unbuilt_after(
    site: &Site,
    built: &HashSet<PageKeyRef<'_>>,
    last: Option<Unbuilt>,
    started: std::time::SystemTime,
) -> Unbuilt {
    let last = last.unwrap_or_default();
    let mut next = Unbuilt::default();
    for page in site.pages.iter().filter(|p| !built.contains(&p.key())) {
        let own = own_files(site, page);
        let looked = last.own.get(page.key().view()) == Some(&own);
        for file in &own {
            if !(looked && next.prints.carry(&last.prints, file)) {
                next.prints.take(file, started);
            }
        }
        next.own.insert(page.key().owned(), own);
    }
    next
}

/// Every file the last rebuild's nodes name, their own files and the files their renders read, each looked at once
/// against its print.
struct Looked {
    /// The files that changed.
    changed: HashSet<PathBuf>,
    /// The prints to keep, once what was seen is acted on.
    prints: Vec<(PathBuf, Look)>,
    /// Each path's place in `prints`, built the first time [`Looked::again`] needs it.
    by_path: Option<HashMap<PathBuf, usize>>,
    /// How many files were looked at, for tests.
    #[cfg(test)]
    files: usize,
    /// How many files [`Looked::again`] looked at, for tests.
    #[cfg(test)]
    relooked: usize,
}

impl Looked {
    /// Looks at the files of `nodes` on `pool`, all at once, changing nothing.
    fn new(
        prints: &Prints,
        nodes: &HashMap<PageKey, PageNode>,
        reported: &BTreeSet<PathBuf>,
        pool: &Pool,
    ) -> Self {
        pool.install(|| {
            let mut files: Vec<&Path> = nodes
                .par_iter()
                .flat_map_iter(|(_, n)| n.own.iter().chain(&n.deps.files).map(PathBuf::as_path))
                .collect();
            // Sorted only to find the repeats, so by bytes, which is cheaper than by components.
            files.par_sort_unstable_by(|a, b| {
                a.as_os_str()
                    .as_encoded_bytes()
                    .cmp(b.as_os_str().as_encoded_bytes())
            });
            files.dedup_by(|a, b| a.as_os_str() == b.as_os_str());
            let looks: Vec<(&Path, Look)> = files
                .par_iter()
                .map(|&f| (f, prints.look(f, reported.contains(f))))
                .collect();
            // Few files change or need a new print, so only those are copied out.
            let changed = looks
                .iter()
                .filter(|(_, look)| look.changed)
                .map(|(f, _)| f.to_path_buf())
                .collect();
            Self {
                changed,
                by_path: None,
                #[cfg(test)]
                files: looks.len(),
                #[cfg(test)]
                relooked: 0,
                prints: looks
                    .into_iter()
                    .filter(|(_, look)| look.keeps())
                    .map(|(f, look)| (f.to_path_buf(), look))
                    .collect(),
            }
        })
    }

    /// Looks at each of `paths` again that was seen unchanged, once however often it is named, on `pool`, keeping
    /// what is seen now in place of what was.
    fn again(
        &mut self,
        prints: &Prints,
        mut paths: Vec<&Path>,
        reported: &BTreeSet<PathBuf>,
        pool: &Pool,
    ) {
        let looks: Vec<(&Path, Look)> = pool.install(|| {
            // Sorted only to find the repeats, as in `Looked::new`.
            paths.par_sort_unstable_by(|a, b| {
                a.as_os_str()
                    .as_encoded_bytes()
                    .cmp(b.as_os_str().as_encoded_bytes())
            });
            paths.dedup_by(|a, b| a.as_os_str() == b.as_os_str());
            let changed = &self.changed;
            paths
                .par_iter()
                .filter(|&&path| !changed.contains(path))
                .map(|&path| (path, prints.look(path, reported.contains(path))))
                .collect()
        });
        #[cfg(test)]
        {
            self.relooked += looks.len();
        }
        for (path, look) in looks {
            if look.changed {
                self.changed.insert(path.to_path_buf());
            }
            if look.keeps() {
                let at = self.by_path.get_or_insert_with(|| {
                    self.prints
                        .iter()
                        .enumerate()
                        .map(|(i, (p, _))| (p.clone(), i))
                        .collect()
                });
                match at.get(path) {
                    Some(&i) => self.prints[i].1 = look,
                    None => {
                        at.insert(path.to_path_buf(), self.prints.len());
                        self.prints.push((path.to_path_buf(), look));
                    }
                }
            }
        }
    }

    /// Whether any file named `_dir.toml` changed.
    fn dir_file_changed(&self) -> bool {
        self.changed.iter().any(|f| is_dir_file(f))
    }

    /// Keeps in `prints` what was seen.
    fn keep(self, prints: &mut Prints) -> HashSet<PathBuf> {
        for (path, look) in self.prints {
            prints.apply(&path, look);
        }
        self.changed
    }
}

/// Every file under the site's and the theme's `layouts/`, `includes/` and `modules/` that `ignore` passes over.
fn code_files(site: &Site) -> BTreeSet<PathBuf> {
    let roots = std::iter::once(site.root.as_path()).chain(site.config.theme.as_deref());
    let ignore = &site.config.ignore;
    let mut files = BTreeSet::new();
    for root in roots {
        for folder in ["layouts", "includes", "modules"] {
            let top = root.join(folder);
            if ignore.ignores_at(&site.root, &top).is_some() {
                continue;
            }
            for entry in walkdir::WalkDir::new(top)
                .into_iter()
                .filter_entry(ignore.keeps(&site.root))
                .flatten()
            {
                files.insert(entry.into_path());
            }
        }
    }
    files
}

/// Which pages must render this time.
struct Plan {
    all: bool,
    dirty: HashSet<PageKey>,
    /// Pages of a paginated file over a collection or a taxonomy that may have changed, and nothing else to render
    /// them: each is reused only if the `pager` the render works out for it hashes as it did.
    pager_pending: HashSet<PageKey>,
    /// Pages whose own files or `page.terms` changed, that are new or gone, or whose draft state changed: the only
    /// pages whose snapshot entry can differ.
    candidates: BTreeSet<PageKey>,
    /// The terms as this load has them, when some taxonomy's terms are read and the plan isn't to render everything.
    terms: Option<changes::TermHashes>,
}

impl Plan {
    fn everything() -> Self {
        Self {
            all: true,
            dirty: HashSet::new(),
            pager_pending: HashSet::new(),
            candidates: BTreeSet::new(),
            terms: None,
        }
    }
}

/// Answers the render's question for each page: render it, or reuse its last result.
struct Reuser<'a> {
    plan: &'a Plan,
    nodes: &'a HashMap<PageKey, PageNode>,
    results: Option<&'a HashMap<PageKey, Rendered>>,
    /// Pages whose results keep no text: it is in the output folder.
    staged: &'a HashMap<PageKey, (PathBuf, u64)>,
    index: &'a PageIndex,
}

impl Reuse for Reuser<'_> {
    fn reuse(
        &self,
        page: &Page,
        assets: &AssetMap,
        ids_now: bool,
        pager: &dyn Fn() -> Option<PagerHash>,
    ) -> Option<Rendered> {
        let key = page.key();
        if self.plan.all
            || self.plan.dirty.contains(key.view())
            || self.staged.contains_key(key.view())
        {
            return None;
        }
        let node = self.nodes.get(key.view())?;
        if node.ids_now != ids_now {
            return None;
        }
        if self.plan.pager_pending.contains(key.view())
            && PagerHash::changed(node.pager, pager(), node.reads.pager_total)
        {
            return None;
        }
        // An `asset()` name or a source link that now resolves differently.
        let assets_same = node
            .deps
            .assets
            .iter()
            .all(|(spec, url)| assets.url(spec).ok().as_ref() == url.as_ref());
        let links_same = node
            .deps
            .links
            .iter()
            .all(|(rel, seen)| &self.index.seen(rel) == seen);
        if !(assets_same && links_same) {
            return None;
        }
        self.results?.get(key.view()).cloned()
    }
}

impl Parsed {
    /// Parses `file` unless its content is what was parsed last time. Only code is read: anything else, such as data
    /// a script loaded, adds nothing to the analysis, and may be a device or a pipe that a read never finishes.
    fn load(&mut self, site: &Site, file: &Path) {
        if !is_code(file) {
            self.files.insert(file.to_path_buf(), (0, None));
            return;
        }
        let regular = std::fs::metadata(file).is_ok_and(|m| m.is_file());
        let text = if regular {
            std::fs::read_to_string(file).ok()
        } else {
            None
        };
        let Some(text) = text else {
            self.files.insert(file.to_path_buf(), (0, None));
            return;
        };
        let hash = xxhash_rust::xxh3::xxh3_64(text.as_bytes());
        if self.files.get(file).is_some_and(|(h, _)| *h == hash) {
            return;
        }
        let unit = parse_file(site, file, &text);
        self.files
            .insert(file.to_path_buf(), (hash, unit.map(Arc::new)));
    }

    fn get(&self, file: &Path) -> Option<&Option<Arc<Unit>>> {
        self.files.get(file).map(|(_, unit)| unit)
    }
}

/// What a file contributes to the analysis: a module or script include whole, or the blocks of a Markdown include
/// or a layout. `None` when it doesn't parse. Any other file, such as data a script loaded, is an empty unit.
pub(crate) fn parse_file(site: &Site, file: &Path, text: &str) -> Option<Unit> {
    parse_code(site, file, &file_code(site, file, text)?)
}

/// A piece of code Rhai parses on its own, with the position of its first character in its file.
pub(crate) type Piece = (String, Span);

/// The code of `file`, whose text is `text`, as the pieces Rhai parses one at a time, each with where it starts: a
/// script whole, or each block of a Markdown or HTML file. `None` when the blocks can't be extracted.
pub(crate) fn file_code(site: &Site, file: &Path, text: &str) -> Option<Vec<Piece>> {
    let ext = file
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let blocks = match ext.as_str() {
        "rhai" => return Some(vec![(text.to_string(), Span { line: 1, column: 1 })]),
        "md" => {
            let ranges = crate::page::code_ranges(text, site.config.markdown.math);
            crate::blocks::extract(text, 1, &ranges).ok()?.blocks
        }
        "html" => crate::blocks::extract_all(text, 1).ok()?.blocks,
        _ => Vec::new(),
    };
    Some(blocks.into_iter().map(|b| (b.source, b.span)).collect())
}

/// The blocks of `page`'s own body, each with where it starts. `None` when they can't be extracted.
pub(crate) fn page_code(site: &Site, page: &Page) -> Option<Vec<Piece>> {
    let blocks = match page.kind {
        PageKind::Markdown => {
            let ranges = page.code_ranges(site.config.markdown.math);
            crate::blocks::extract(&page.body, page.body_line, &ranges).map(|e| e.blocks)
        }
        PageKind::Template { .. } => {
            crate::blocks::extract_all(&page.body, page.body_line).map(|e| e.blocks)
        }
    };
    Some(
        blocks
            .ok()?
            .into_iter()
            .map(|b| (b.source, b.span))
            .collect(),
    )
}

/// `code`, the pieces of `file`, parsed into a unit with one syntax tree for each piece. `None` when one doesn't
/// parse.
pub(crate) fn parse_code(site: &Site, file: &Path, code: &[Piece]) -> Option<Unit> {
    let asts = code
        .iter()
        .map(|(source, span)| site.engine.parse(source).ok().map(|ast| (ast, *span)))
        .collect::<Option<Vec<_>>>()?;
    let script = file
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("rhai"));
    Some(Unit {
        file: file.to_path_buf(),
        asts,
        module: script && site.engine.module_registry().is_module(file),
    })
}

/// The blocks of `page`'s own body as a unit. `None` when they can't be extracted or don't parse.
pub(crate) fn page_unit(site: &Site, page: &Page) -> Option<Unit> {
    parse_code(site, &page.source, &page_code(site, page)?)
}

/// Analyses all the code `page` ran: its blocks, its sidecar, and every layout, include and module it used.
fn analyse_page(site: &Site, page: &Page, deps: &Deps, parsed: &Parsed) -> Reads {
    let Some(own) = page_unit(site, page) else {
        return Reads::everything();
    };
    let mut units: Vec<&Unit> = vec![&own];
    for file in deps.files.iter().chain(&page.sidecar) {
        match parsed.get(file) {
            Some(Some(unit)) => units.push(unit),
            // Code that's gone or doesn't parse: what the page ran can't be analysed.
            Some(None) if is_code(file) => return Reads::everything(),
            Some(None) => {}
            None => return Reads::everything(),
        }
    }
    if units.iter().all(|u| u.asts.is_empty()) {
        return Reads::nothing();
    }
    let mut reads = analysis::analyse(&units);
    // Only a paginated file's pages have a `pager`, so only theirs is looked for, sparing every other page the walk.
    reads.pager_total = page.pager.is_some() && analysis::may_read_pager_total(&units);
    reads
}

pub(crate) fn is_code(file: &Path) -> bool {
    file.extension().is_some_and(|e| {
        ["rhai", "md", "html"]
            .iter()
            .any(|c| e.eq_ignore_ascii_case(c))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        // Dated a second back, as `serve`'s quiet period leaves a saved file by the time a rebuild starts.
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(1))
            .unwrap();
    }

    fn missing_fields(rebuilt: &Rebuilt) -> Vec<String> {
        let findings = match &rebuilt.result {
            Ok((_, report)) => &report.findings,
            Err(failure) => &failure.findings,
        };
        findings
            .iter()
            .filter(|f| f.rule == reuben_a11y::Rule::MissingField)
            .map(|f| f.message.clone())
            .collect()
    }

    /// The config that turns `missing-field` on for `serve`.
    const ENABLE_MISSING_FIELD: &str = "[a11y]\nenable = [\"missing-field\"]\n";

    #[test]
    fn serve_clears_a_warning_once_a_page_sets_the_field() {
        let tmp = assert_fs::TempDir::new().unwrap();
        let root = tmp.path();
        write(root, "reuben.toml", ENABLE_MISSING_FIELD);
        write(
            root,
            "layouts/default.html",
            "<html><body>{{ page.hero }}{{ content }}</body></html>\n",
        );
        write(root, "content/a.md", "---\ntitle: A\n---\nA\n");
        write(root, "content/b.md", "---\ntitle: B\n---\nB\n");
        let render = RenderOptions {
            drafts: false,
            jobs: None,
        };
        let mut session = Incremental::new(root, LoadOptions::default(), render);
        let first = session.rebuild(&BTreeSet::new());
        assert_eq!(missing_fields(&first), ["no page has a field named `hero`"]);

        write(root, "content/a.md", "---\ntitle: A\nhero: big\n---\nA\n");
        let reported = BTreeSet::from([root.join("content/a.md")]);
        let second = session.rebuild(&reported);
        assert_eq!(missing_fields(&second), Vec::<String>::new());

        let before = session.scans.groups_scanned();
        write(root, "content/b.md", "---\ntitle: B\n---\nB, edited\n");
        let reported = BTreeSet::from([root.join("content/b.md")]);
        let third = session.rebuild(&reported);
        assert_eq!(missing_fields(&third), Vec::<String>::new());
        assert_eq!(session.scans.groups_scanned() - before, 1);
    }

    /// An item that can't be hashed can't be compared with the last one, so its page renders on every rebuild, while
    /// a hashable item beside it keeps its page.
    #[test]
    fn an_unhashable_item_renders_its_page_every_time() {
        let tmp = assert_fs::TempDir::new().unwrap();
        let root = tmp.path();
        write(
            root,
            "data/team.rhai",
            "[#{ id: \"a\", f: Fn(\"to_string\") }, #{ id: \"b\" }]\n",
        );
        write(
            root,
            "content/member.md",
            "---\ntitle: M\ngenerate:\n  from: data.team\n  address: /m/:slug/\n  slug: id\n---\n{{ item.id }}\n",
        );
        let render = RenderOptions {
            drafts: false,
            jobs: None,
        };
        let mut session = Incremental::new(root, LoadOptions::default(), render);
        let first = session.rebuild(&BTreeSet::new());
        assert!(first.result.is_ok());
        assert_eq!(first.stats.rendered, 2);
        for _ in 0..2 {
            let again = session.rebuild(&BTreeSet::new());
            assert!(again.result.is_ok());
            assert_eq!(
                again.stats,
                RebuildStats {
                    rendered: 1,
                    reused: 1
                }
            );
        }
    }

    /// A cache written before snapshots kept the terms' hashes reads with none of them; a rebuild then renders
    /// everything rather than trust hashes it doesn't have.
    #[test]
    fn a_snapshot_without_the_terms_hashes_renders_everything() {
        let tmp = assert_fs::TempDir::new().unwrap();
        let root = tmp.path();
        write(root, "reuben.toml", "title = \"T\"\n[taxonomies.tags]\n");
        write(
            root,
            "content/blog/a.md",
            "---\ntitle: A\ntags: [x]\n---\nA.\n",
        );
        write(root, "content/blog/b.md", "---\ntitle: B\n---\nB.\n");
        write(
            root,
            "content/tags/term.md",
            "---\ntitle: T\ngenerate: {from: taxonomies.tags, address: /tags/:slug/}\n---\n{{ item.count }}\n",
        );
        let render = RenderOptions {
            drafts: false,
            jobs: None,
        };
        let mut session = Incremental::new(root, LoadOptions::default(), render);
        assert_eq!(session.rebuild(&BTreeSet::new()).stats.rendered, 3);
        assert_eq!(session.rebuild(&BTreeSet::new()).stats.rendered, 0);
        let snapshot = &mut session.state.as_mut().unwrap().snapshot;
        snapshot.taxonomies.clear();
        for page in snapshot.pages.values_mut() {
            page.carried = None;
        }
        assert_eq!(session.rebuild(&BTreeSet::new()).stats.rendered, 3);
        assert_eq!(session.rebuild(&BTreeSet::new()).stats.rendered, 0);
    }

    #[test]
    fn a_session_starts_its_threads_once() {
        // Threads started for each rebuild each get their own allocator arena, which keeps what a rebuild frees,
        // so `serve` grew by the memory of a rebuild on every edit.
        let tmp = assert_fs::TempDir::new().unwrap();
        let root = tmp.path();
        write(root, "content/a.md", "---\ntitle: A\n---\nA\n");
        let render = RenderOptions {
            drafts: false,
            jobs: Some(2),
        };
        let started = || crate::site::POOLS_STARTED.with(std::cell::Cell::get);
        let before = started();
        let mut session = Incremental::new(root, LoadOptions::default(), render);
        assert!(session.rebuild(&BTreeSet::new()).result.is_ok());
        write(root, "content/a.md", "---\ntitle: A\n---\nA, edited\n");
        assert!(
            session
                .rebuild(&BTreeSet::from([root.join("content/a.md")]))
                .result
                .is_ok()
        );
        assert!(session.save(&tmp.path().join("cache")).unwrap());
        session.reset();
        assert!(session.rebuild(&BTreeSet::new()).result.is_ok());
        assert!(session.build(&tmp.path().join("out")).is_ok());
        assert_eq!(started() - before, 1);
    }

    /// How many collection items have been built for pages under `root`.
    fn items_built(root: &Path) -> usize {
        crate::collections::ITEMS_BUILT
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.starts_with(root))
            .count()
    }

    /// Rebuilds after the edits in `changed`, checks the result against a clean render, and returns how many
    /// collection items the rebuild built.
    #[track_caller]
    fn items_rebuilt(
        session: &mut Incremental,
        root: &Path,
        changed: &[&str],
        after: &str,
    ) -> usize {
        let before = items_built(root);
        let reported: BTreeSet<PathBuf> = changed.iter().map(|rel| root.join(rel)).collect();
        let mut rebuilt = session.rebuild(&reported);
        let built = items_built(root) - before;
        assert_clean(&rebuilt, root, after);
        let generation = rebuilt.generation();
        if let Ok((_, report)) = &mut rebuilt.result {
            session.recycle(generation, std::mem::take(&mut report.findings));
        }
        built
    }

    /// The terms take each carrier's item that no read collection lists, and give it to the next terms built: an
    /// edit builds the edited page's item alone and moves every other into the new terms rather than copying it.
    #[test]
    fn a_carriers_edit_builds_its_item_alone_and_moves_the_others_into_the_terms() {
        let tmp = assert_fs::TempDir::new().unwrap();
        let root = tmp.path();
        write(root, "reuben.toml", "title = \"T\"\n[taxonomies.tags]\n");
        for (name, tags) in [("a", "[x, y]"), ("b", "[y]"), ("c", "[x]")] {
            write(
                root,
                &format!("content/blog/{name}.md"),
                &format!("---\ntitle: {name}\ntags: {tags}\n---\n{name} first.\n\n{name} rest.\n"),
            );
        }
        write(
            root,
            "content/tags/term.md",
            "---\ntitle: T\ngenerate: {from: taxonomies.tags, address: /tags/:slug/}\n---\n{{ item.pages.map(|p| p.title + \"=\" + p.summary) }}\n",
        );
        let render = RenderOptions {
            drafts: false,
            jobs: None,
        };
        let copied = || {
            crate::collections::TERM_ITEMS_COPIED
                .lock()
                .unwrap()
                .iter()
                .filter(|p| p.starts_with(root))
                .count()
        };
        let mut session = Incremental::new(root, LoadOptions::default(), render);
        assert_eq!(items_rebuilt(&mut session, root, &[], "the first build"), 3);
        // A title edit changes the terms, which are built again from `b.md`'s new item and the others'.
        write(
            root,
            "content/blog/b.md",
            "---\ntitle: bee\ntags: [y]\n---\nb first.\n\nb rest.\n",
        );
        let before = copied();
        assert_eq!(
            items_rebuilt(&mut session, root, &["content/blog/b.md"], "a title edit"),
            1
        );
        assert_eq!(copied(), before, "the items were copied into the new terms");
        // An edit past the summary leaves every item and the terms as they were.
        write(
            root,
            "content/blog/a.md",
            "---\ntitle: a\ntags: [x, y]\n---\na first.\n\na rest, edited.\n",
        );
        assert_eq!(
            items_rebuilt(&mut session, root, &["content/blog/a.md"], "a body edit"),
            0
        );
        write(
            root,
            "content/blog/c.md",
            "---\ntitle: sea\ntags: [x]\n---\nc first.\n\nc rest.\n",
        );
        assert_eq!(
            items_rebuilt(
                &mut session,
                root,
                &["content/blog/c.md"],
                "a second title edit"
            ),
            1
        );
        assert_eq!(copied(), before, "the items were copied into the new terms");
    }

    #[test]
    fn a_rebuild_builds_collection_items_only_for_pages_that_changed() {
        let tmp = assert_fs::TempDir::new().unwrap();
        let root = tmp.path();
        write(
            root,
            "reuben.toml",
            "[collections.writing]\nfolders = [\"posts\", \"notes\"]\nsort = \"title\"\n",
        );
        write(
            root,
            "content/index.md",
            "---\ntitle: Home\n---\n{{ collections.writing.map(|p| p.title + \":\" + p.summary).reduce(|a, b| a + \",\" + b, \"\") }}\n\n\
             {{ collections.docs.len() }} {{ collections.writing.tree.children.len() }}\n",
        );
        write(
            root,
            "content/posts/a.md",
            "---\ntitle: A\n---\n# A\n\nAlpha.\n",
        );
        write(root, "content/posts/b.md", "---\ntitle: B\n---\nBeta.\n");
        write(root, "content/notes/c.md", "---\ntitle: C\n---\nGamma.\n");
        write(root, "content/docs/d.md", "---\ntitle: D\n---\nDelta.\n");
        let render = RenderOptions {
            drafts: false,
            jobs: None,
        };
        let mut session = Incremental::new(root, LoadOptions::default(), render);
        assert_eq!(items_rebuilt(&mut session, root, &[], "the first build"), 4);

        write(
            root,
            "content/posts/a.md",
            "---\ntitle: A\n---\n# A\n\nAlpha, edited.\n",
        );
        assert_eq!(
            items_rebuilt(&mut session, root, &["content/posts/a.md"], "a body edit"),
            1
        );

        write(root, "content/notes/c.md", "---\ntitle: Z\n---\nGamma.\n");
        assert_eq!(
            items_rebuilt(&mut session, root, &["content/notes/c.md"], "a title edit"),
            1
        );

        write(root, "content/posts/e.md", "---\ntitle: E\n---\nEpsilon.\n");
        assert_eq!(
            items_rebuilt(&mut session, root, &["content/posts/e.md"], "a new page"),
            1
        );

        std::fs::remove_file(root.join("content/posts/b.md")).unwrap();
        assert_eq!(
            items_rebuilt(
                &mut session,
                root,
                &["content/posts/b.md"],
                "a removed page"
            ),
            0
        );

        write(root, "content/docs/d.md", "---\ntitle: D\n---\nDelta.\n");
        assert_eq!(
            items_rebuilt(
                &mut session,
                root,
                &["content/docs/d.md"],
                "a save that changes nothing"
            ),
            0
        );

        // `collections` on each item names the collections the page is in, so moving the page into another one
        // changes its item.
        write(
            root,
            "reuben.toml",
            "[collections.writing]\nfolders = [\"posts\", \"notes\", \"docs\"]\nsort = \"-title\"\n",
        );
        assert!(items_rebuilt(&mut session, root, &["reuben.toml"], "a config edit") >= 1);
    }

    #[test]
    fn a_reused_page_keeps_its_where_result() {
        let tmp = assert_fs::TempDir::new().unwrap();
        let root = tmp.path();
        write(
            root,
            "reuben.toml",
            "[collections.f]\nfolders = [\"blog\"]\nwhere = \"page.title != \\\"\\\"\"\n",
        );
        write(root, "content/blog/a.md", "---\ntitle: A\n---\nA\n");
        write(root, "content/blog/b.md", "---\ntitle: B\n---\nB\n");
        let evals = |page: &str| {
            let path = root.join(page);
            crate::collections::WHERE_EVALS
                .lock()
                .unwrap()
                .iter()
                .filter(|p| **p == path)
                .count()
        };
        let mut session = session(root, false);
        session.rebuild(&BTreeSet::new());
        let before = (evals("content/blog/a.md"), evals("content/blog/b.md"));
        write(root, "content/blog/b.md", "---\ntitle: B\n---\nB, edited\n");
        session.rebuild(&BTreeSet::from([root.join("content/blog/b.md")]));
        let after = (evals("content/blog/a.md"), evals("content/blog/b.md"));
        // A test build that reuses pages loads afresh too, to check the reused ones, so both run once more there.
        assert_eq!(
            (after.0 - before.0) + 1,
            after.1 - before.1,
            "{before:?} {after:?}"
        );
    }

    /// A site with a `missing-field` read in its layout and page, and a `shadowed-function` in its page, with
    /// `config` as its `reuben.toml`.
    fn script_problems_site(config: &str) -> assert_fs::TempDir {
        let tmp = assert_fs::TempDir::new().unwrap();
        let root = tmp.path();
        write(root, "reuben.toml", config);
        write(
            root,
            "layouts/default.html",
            "<html><body>{{ page.titel }}{{ content }}</body></html>\n",
        );
        write(
            root,
            "content/a.md",
            "---\ntitle: A\n---\n{{ page.hero }} {{ fn escape(s) { s } escape(\"a\") }}\n",
        );
        tmp
    }

    /// A session over `root`, loaded as `check` loads when `lint`, and as `build` and `serve` load otherwise.
    fn session(root: &Path, lint: bool) -> Incremental {
        let load = LoadOptions {
            lint,
            ..Default::default()
        };
        let render = RenderOptions {
            drafts: false,
            jobs: None,
        };
        Incremental::new(root, load, render)
    }

    /// The rules of the script findings of `rebuilt`.
    fn script_rules(rebuilt: &Rebuilt) -> Vec<reuben_a11y::Rule> {
        let findings = match &rebuilt.result {
            Ok((_, report)) => &report.findings,
            Err(failure) => &failure.findings,
        };
        findings
            .iter()
            .map(|f| f.rule)
            .filter(|r| crate::config::LINT_RULES.contains(r))
            .collect()
    }

    #[test]
    fn disable_beats_check_and_runs_no_scan() {
        let tmp =
            script_problems_site("[a11y]\ndisable = [\"missing-field\", \"shadowed-function\"]\n");
        let mut check = session(tmp.path(), true);
        let rebuilt = check.rebuild(&BTreeSet::new());
        assert_eq!(script_rules(&rebuilt), []);
        assert_eq!(check.scans.groups_scanned(), 0);
    }

    #[test]
    fn a_default_build_runs_no_scan() {
        let tmp = script_problems_site("");
        let mut build = session(tmp.path(), false);
        let rebuilt = build.rebuild(&BTreeSet::new());
        assert_eq!(script_rules(&rebuilt), []);
        assert_eq!(build.scans.groups_scanned(), 0);

        // The same site under `check` scans its page and layout and reports both rules.
        let mut check = session(tmp.path(), true);
        let rebuilt = check.rebuild(&BTreeSet::new());
        let mut rules = script_rules(&rebuilt);
        rules.sort();
        rules.dedup();
        assert_eq!(
            rules,
            [
                reuben_a11y::Rule::MissingField,
                reuben_a11y::Rule::ShadowedFunction
            ]
        );
        assert_eq!(check.scans.groups_scanned(), 2);
    }

    /// A small site under a default session, rebuilt once.
    fn bookkeeping_site() -> (assert_fs::TempDir, Incremental) {
        let tmp = assert_fs::TempDir::new().unwrap();
        let root = tmp.path();
        write(root, "layouts/default.html", "<main>{{ content }}</main>\n");
        write(root, "includes/note.md", "Note\n");
        write(root, "content/a.md", "---\ntitle: A\n---\nA\n");
        write(root, "content/b.md", "---\ntitle: B\n---\nB\n");
        let mut session = session(root, false);
        rebuild_and_recycle(&mut session, &BTreeSet::new());
        (tmp, session)
    }

    /// Rebuilds, then hands a successful report's findings back as `serve` does.
    fn rebuild_and_recycle(session: &mut Incremental, reported: &BTreeSet<PathBuf>) -> Rebuilt {
        let mut rebuilt = session.rebuild(reported);
        let generation = rebuilt.generation();
        if let Ok((_, report)) = &mut rebuilt.result {
            session.recycle(generation, std::mem::take(&mut report.findings));
        }
        rebuilt
    }

    /// Rewrites `rel` under the session's root and rebuilds, reporting it.
    fn edit(session: &mut Incremental, rel: &str, text: &str) -> RebuildStats {
        let path = session.root.join(rel);
        write(&session.root, rel, text);
        rebuild_and_recycle(session, &BTreeSet::from([path])).stats
    }

    /// The findings of `result`, as text.
    fn findings_text(result: &RenderResult) -> String {
        let findings = match result {
            Ok((_, report)) => &report.findings,
            Err(failure) => &failure.findings,
        };
        format!("{findings:#?}")
    }

    /// A site of four pages, each with a broken link, under a default session.
    fn broken_links_site() -> (assert_fs::TempDir, Incremental) {
        let tmp = assert_fs::TempDir::new().unwrap();
        let root = tmp.path();
        write(root, "layouts/default.html", "<main>{{ content }}</main>\n");
        for name in ["a", "b", "c", "d"] {
            write(
                root,
                &format!("content/{name}.md"),
                &format!("---\ntitle: {name}\n---\n[gone](/gone-{name}/)\n"),
            );
        }
        let session = session(root, false);
        (tmp, session)
    }

    /// The edits the findings tests make, each to one page and each changing its findings.
    const FINDINGS_EDITS: [(&str, &str); 3] = [
        (
            "content/a.md",
            "---\ntitle: a\n---\n[gone](/gone-a/) [also](/also-gone/)\n",
        ),
        ("content/b.md", "---\ntitle: b\n---\nNo links now.\n"),
        (
            "content/c.md",
            "---\ntitle: c\n---\n[a](/a/) [gone](/gone-c/)\n",
        ),
    ];

    /// Makes [`FINDINGS_EDITS`] one at a time, recycling each report's findings or not, and checks every rebuild's
    /// findings against a clean render's. Returns how many pages' findings each rebuild worked out.
    fn findings_after_edits(recycle: bool) -> Vec<usize> {
        let (_tmp, mut session) = broken_links_site();
        let first = session.rebuild(&BTreeSet::new());
        if recycle {
            let (generation, findings) = report_findings(first);
            session.recycle(generation, findings);
        }
        let mut worked = Vec::new();
        for (rel, text) in FINDINGS_EDITS {
            let (rebuilt, n) = edit_page(&mut session, rel, text);
            worked.push(n);
            if recycle {
                let (generation, findings) = report_findings(rebuilt);
                session.recycle(generation, findings);
            }
        }
        worked
    }

    /// Checks `rebuilt`'s findings against a clean render of `root`, which has some `link-target` ones.
    #[track_caller]
    fn assert_same_findings(rebuilt: &Rebuilt, root: &Path, edited: &str) {
        let render = RenderOptions {
            drafts: false,
            jobs: None,
        };
        let (_, clean) =
            Site::load_and_render(root, &LoadOptions::default(), &render).expect("the site loads");
        // A failed build runs no `link-target` check for unbuilt files.
        let ok = clean.is_ok();
        let clean = findings_text(&clean);
        assert!(!ok || clean.contains("LinkTarget"), "{clean}");
        assert_eq!(
            findings_text(&rebuilt.result),
            clean,
            "after editing {edited}"
        );
    }

    #[test]
    fn recycled_findings_splice_like_a_kept_copy() {
        let worked = findings_after_edits(true);
        assert_eq!(worked, [1, 1, 1], "only the edited page is worked out");
    }

    #[test]
    fn a_session_that_never_recycles_works_out_every_page() {
        let worked = findings_after_edits(false);
        assert_eq!(
            worked,
            [4, 4, 4],
            "with no list to splice into, the full path runs"
        );
    }

    /// Rewrites `rel` and rebuilds, checking the findings against a clean render's, and returns the rebuild and how
    /// many pages' findings it worked out.
    fn edit_page(session: &mut Incremental, rel: &str, text: &str) -> (Rebuilt, usize) {
        let root = session.root.clone();
        write(&root, rel, text);
        let before = session.work.findings_worked;
        let rebuilt = session.rebuild(&BTreeSet::from([root.join(rel)]));
        let worked = session.work.findings_worked - before;
        assert_same_findings(&rebuilt, &root, rel);
        (rebuilt, worked)
    }

    /// [`edit_page`] on `content/a.md`.
    fn edit_a(session: &mut Incremental, text: &str) -> (Rebuilt, usize) {
        edit_page(session, "content/a.md", text)
    }

    /// The generation and findings of a rebuild that succeeded.
    fn report_findings(rebuilt: Rebuilt) -> (u64, Vec<Finding>) {
        let generation = rebuilt.generation();
        (
            generation,
            rebuilt.result.expect("the site builds").1.findings,
        )
    }

    #[test]
    fn a_stale_list_of_the_same_length_is_never_spliced() {
        let (_tmp, mut session) = broken_links_site();
        let (stale, findings) = report_findings(session.rebuild(&BTreeSet::new()));
        // The same count of findings, but `a`'s now names another target.
        let (second, worked) = edit_a(&mut session, "---\ntitle: a\n---\n[gone](/gone-b/)\n");
        assert_eq!(worked, 4);
        assert_eq!(report_findings(second).1.len(), findings.len());
        session.recycle(stale, findings);
        // `a` is reused, so a splice into the stale list would keep its `/gone-a/` finding.
        let (_, worked) = edit_page(
            &mut session,
            "content/c.md",
            "---\ntitle: c\n---\n[gone](/gone-c/) C\n",
        );
        assert_eq!(worked, 4, "a stale list runs the full path");
    }

    #[test]
    fn a_recycled_list_serves_one_rebuild() {
        let (_tmp, mut session) = broken_links_site();
        let (generation, first) = report_findings(session.rebuild(&BTreeSet::new()));
        session.recycle(generation, first);
        let (_, worked) = edit_a(&mut session, "---\ntitle: a\n---\n[gone](/gone-a/) A\n");
        assert_eq!(worked, 1);
        // Not handed back after that rebuild, so this one has nothing to splice into.
        let (_, worked) = edit_a(&mut session, "---\ntitle: a\n---\n[gone](/gone-a/) A2\n");
        assert_eq!(worked, 4);
    }

    #[test]
    fn a_second_list_for_one_rebuild_is_ignored() {
        let (_tmp, mut session) = broken_links_site();
        let (generation, first) = report_findings(session.rebuild(&BTreeSet::new()));
        let mut wrong = first.clone();
        for f in &mut wrong {
            f.message = "not this rebuild's".into();
        }
        session.recycle(generation, first);
        session.recycle(generation, wrong);
        let (_, worked) = edit_a(&mut session, "---\ntitle: a\n---\n[gone](/gone-a/) A\n");
        assert_eq!(
            worked, 1,
            "the first list is spliced into, and matches a clean render"
        );
    }

    #[test]
    fn a_stale_or_foreign_list_is_never_spliced() {
        let (_tmp, mut session) = broken_links_site();
        let (stale, first) = report_findings(session.rebuild(&BTreeSet::new()));
        // A report from before the last rebuild, with another count of page findings, is dropped.
        let (_, worked) = edit_a(&mut session, "---\ntitle: a\n---\nA\n");
        assert_eq!(worked, 4);
        session.recycle(stale, first);
        let (third, worked) = edit_a(&mut session, "---\ntitle: a\n---\nA again\n");
        assert_eq!(worked, 4, "a stale list runs the full path");
        // A list of another length, even with the right generation, is not this rebuild's, and is dropped.
        let (generation, mut foreign) = report_findings(third);
        foreign.pop();
        session.recycle(generation, foreign);
        let (_, worked) = edit_a(&mut session, "---\ntitle: a\n---\nA, third\n");
        assert_eq!(worked, 4, "a foreign list runs the full path");
    }

    #[test]
    fn a_failed_rebuild_takes_no_list() {
        let (_tmp, mut session) = broken_links_site();
        session.rebuild(&BTreeSet::new());
        let (failed, _) = edit_a(&mut session, "---\ntitle: a\n---\n{{ nope() }}\n");
        let generation = failed.generation();
        let failed = failed.result.expect_err("the page fails").findings;
        session.recycle(generation, failed);
        let (_, worked) = edit_a(&mut session, "---\ntitle: a\n---\nA, fixed\n");
        assert_eq!(worked, 4, "a failure's findings are never spliced");
    }

    /// How many content pages the last rebuild's load read and took from the load before.
    fn loads(session: &mut Incremental, rel: &str, text: &str) -> (usize, usize) {
        let (read, reused) = (session.work.pages_read, session.work.pages_reused);
        edit(session, rel, text);
        (
            session.work.pages_read - read,
            session.work.pages_reused - reused,
        )
    }

    #[test]
    fn a_load_reads_again_only_pages_whose_own_files_changed() {
        let (tmp, mut session) = bookkeeping_site();
        let root = tmp.path().to_path_buf();
        write(&root, "content/docs/c.md", "---\ntitle: C\n---\nC\n");
        write(&root, "content/docs/_dir.toml", "layout = \"default\"\n");
        write(&root, "content/b.rhai", "fn shout(s) { s }\n");
        write(&root, "modules/m.rhai", "fn one() { 1 }\n");
        write(
            &root,
            "content/own.md",
            "---\ntitle: O\nmodules: [\"m\"]\n---\n{{ m::one() }}\n",
        );
        session.rebuild(&BTreeSet::new());
        assert_eq!(
            session.work.pages_reused, 0,
            "files came, so nothing was taken"
        );
        // a, b, docs/c and own: a body edit reads only its page; own's names resolve as they did, so it is taken.
        assert_eq!(
            loads(&mut session, "content/a.md", "---\ntitle: A\n---\nA2\n"),
            (1, 3)
        );
        assert_eq!(
            loads(
                &mut session,
                "content/b.rhai",
                "fn shout(s) { s + \"!\" }\n"
            ),
            (1, 3)
        );
        assert_eq!(
            loads(
                &mut session,
                "layouts/default.html",
                "<main>{{ content }}!</main>\n"
            ),
            (0, 4)
        );
        assert_eq!(
            loads(&mut session, "modules/m.rhai", "fn one() { 2 }\n"),
            (0, 4)
        );
        // A `_dir.toml`, the config, or a file that comes or goes reads every page.
        assert_eq!(
            loads(
                &mut session,
                "content/docs/_dir.toml",
                "layout = \"default\"\ndraft = false\n"
            ),
            (4, 0)
        );
        assert_eq!(
            loads(&mut session, "reuben.toml", "title = \"T2\"\n"),
            (4, 0)
        );
        assert_eq!(
            loads(&mut session, "content/d.md", "---\ntitle: D\n---\nD\n"),
            (5, 0)
        );
        std::fs::remove_file(root.join("content/d.md")).unwrap();
        session.rebuild(&BTreeSet::from([root.join("content/d.md")]));
        assert_eq!(
            loads(&mut session, "content/a.md", "---\ntitle: A\n---\nA3\n"),
            (1, 3)
        );
        // A page that fails to load has nothing to take, so it is read every time until it loads.
        assert_eq!(
            loads(&mut session, "content/a.md", "---\ntitle: [\n---\nA\n"),
            (1, 3)
        );
        assert_eq!(
            loads(&mut session, "content/b.md", "---\ntitle: B\n---\nB2\n"),
            (2, 2)
        );
        assert_eq!(
            loads(&mut session, "content/a.md", "---\ntitle: A\n---\nA4\n"),
            (1, 3)
        );
        // A folder whose `index.md` is a draft makes every page in it one. This session builds without drafts, so a
        // draft never renders and keeps no node; the session keeps its own files' prints apart, and a load takes it
        // while they are unchanged. Here a load reads only the edited page, and is the same as a fresh one.
        write(
            &root,
            "content/wip/index.md",
            "---\ntitle: W\ndraft: true\n---\nW\n",
        );
        assert_eq!(
            loads(&mut session, "content/wip/x.md", "---\ntitle: X\n---\nX\n"),
            (6, 0)
        );
        assert_eq!(
            loads(&mut session, "content/wip/x.md", "---\ntitle: X\n---\nX2\n"),
            (1, 5)
        );
        assert_eq!(
            loads(&mut session, "content/a.md", "---\ntitle: A\n---\nA5\n"),
            (1, 5)
        );
    }

    #[test]
    fn a_body_edit_prunes_no_prints() {
        let (_tmp, mut session) = bookkeeping_site();
        let before = session.work.retains;
        let stats = edit(
            &mut session,
            "content/a.md",
            "---\ntitle: A\n---\nA, edited\n",
        );
        assert_eq!(stats.rendered, 1);
        assert_eq!(session.work.retains, before);
    }

    #[test]
    fn a_sidecar_that_comes_and_goes_renders_its_page() {
        let (_tmp, mut session) = bookkeeping_site();
        let stats = edit(&mut session, "content/a.rhai", "let x = 1;\n");
        assert_eq!(stats.rendered, 1);
        let path = session.root.join("content/a.rhai");
        std::fs::remove_file(&path).unwrap();
        let stats = session.rebuild(&BTreeSet::from([path])).stats;
        assert_eq!(stats.rendered, 1);
    }

    #[test]
    fn a_body_edit_checks_only_its_own_links() {
        let (_tmp, mut session) = bookkeeping_site();
        assert_eq!(
            session.work.links_checked, 2,
            "the first rebuild checks both"
        );
        edit(
            &mut session,
            "content/a.md",
            "---\ntitle: A\n---\n[b](/b/)\n",
        );
        assert_eq!(session.work.links_checked, 3);
        // A new page adds an output key, which can answer any page's link.
        edit(&mut session, "content/c.md", "---\ntitle: C\n---\nC\n");
        assert_eq!(session.work.links_checked, 6);
        // A failed rebuild runs no check and leaves nothing to reuse, so the next one checks everything.
        edit(
            &mut session,
            "content/c.md",
            "---\ntitle: C\n---\n{{ nope() }}\n",
        );
        assert_eq!(session.work.links_checked, 6);
        edit(
            &mut session,
            "content/c.md",
            "---\ntitle: C\n---\nC again\n",
        );
        assert_eq!(session.work.links_checked, 9);
    }

    #[test]
    fn a_body_edit_works_out_only_its_own_findings() {
        let (_tmp, mut session) = bookkeeping_site();
        assert_eq!(session.work.findings_worked, 2);
        edit(
            &mut session,
            "content/a.md",
            "---\ntitle: A\n---\nA, edited\n",
        );
        assert_eq!(session.work.findings_worked, 3);
        // A page that asks for an anchor is worked out every time, since its target may have rendered.
        edit(
            &mut session,
            "content/a.md",
            "---\ntitle: A\n---\n[b](/b/#gone)\n",
        );
        assert_eq!(session.work.findings_worked, 4);
        edit(
            &mut session,
            "content/b.md",
            "---\ntitle: B\n---\nB, edited\n",
        );
        assert_eq!(session.work.findings_worked, 6);
        // A new page adds an output key, which can answer any page's link, so every page is worked out.
        edit(&mut session, "content/c.md", "---\ntitle: C\n---\nC\n");
        assert_eq!(session.work.findings_worked, 9);
    }

    #[test]
    fn a_rebuild_looks_at_each_file_its_nodes_name_once() {
        let (tmp, mut session) = bookkeeping_site();
        write(
            tmp.path(),
            "content/b.md",
            "---\ntitle: B\n---\n{{ include(\"note.md\") }}\n",
        );
        session.rebuild(&BTreeSet::from([tmp.path().join("content/b.md")]));
        let named: BTreeSet<PathBuf> = session
            .state
            .as_ref()
            .unwrap()
            .nodes
            .values()
            .flat_map(|n| n.own.iter().chain(&n.deps.files).cloned())
            .collect();
        // Both pages' sources, the `_dir.toml` they share, the layout they share and the include.
        assert_eq!(named.len(), 5, "{named:#?}");
        let before = session.work.files_looked;
        let stats = edit(
            &mut session,
            "content/a.md",
            "---\ntitle: A\n---\nA, edited\n",
        );
        assert_eq!(stats.rendered, 1);
        assert_eq!(session.work.files_looked - before, named.len());
    }

    /// The output of `result`, each file's entry as text, in path order.
    fn output_text(result: &RenderResult) -> std::collections::BTreeMap<PathBuf, String> {
        match result {
            Ok((output, _)) => output
                .files
                .iter()
                .map(|(rel, file)| (rel.clone(), format!("{file:?}")))
                .collect(),
            Err(_) => std::collections::BTreeMap::new(),
        }
    }

    /// Checks `rebuilt`'s output and findings against a clean render of `root`.
    #[track_caller]
    fn assert_clean(rebuilt: &Rebuilt, root: &Path, after: &str) {
        let render = RenderOptions {
            drafts: false,
            jobs: None,
        };
        let (_, clean) =
            Site::load_and_render(root, &LoadOptions::default(), &render).expect("the site loads");
        assert_eq!(
            findings_text(&rebuilt.result),
            findings_text(&clean),
            "findings after {after}"
        );
        assert_eq!(rebuilt.result.is_ok(), clean.is_ok(), "after {after}");
        assert_eq!(
            output_text(&rebuilt.result),
            output_text(&clean),
            "output after {after}"
        );
    }

    /// [`rebuild_and_recycle`], checking the output and findings against a clean render first.
    #[track_caller]
    fn rebuild_clean(session: &mut Incremental, reported: &BTreeSet<PathBuf>, after: &str) {
        let mut rebuilt = session.rebuild(reported);
        assert_clean(&rebuilt, &session.root.clone(), after);
        let generation = rebuilt.generation();
        if let Ok((_, report)) = &mut rebuilt.result {
            session.recycle(generation, std::mem::take(&mut report.findings));
        }
    }

    /// Every file the session's nodes name, each once: what a look before the next load sees.
    fn named_files(session: &Incremental) -> usize {
        let state = session.state.as_ref().unwrap();
        state
            .nodes
            .values()
            .flat_map(|n| n.own.iter().chain(&n.deps.files))
            .collect::<HashSet<_>>()
            .len()
    }

    #[test]
    fn a_load_that_takes_no_page_looks_at_each_file_once() {
        let tmp = assert_fs::TempDir::new().unwrap();
        let root = tmp.path().to_path_buf();
        write(
            &root,
            "layouts/default.html",
            "<main>{{ include(\"one.md\") }}{{ include(\"two.md\") }}{{ content }}</main>\n",
        );
        write(&root, "includes/one.md", "One\n");
        write(&root, "includes/two.md", "Two\n");
        write(&root, "content/a.md", "---\ntitle: A\n---\nA\n");
        // Pages that share their folders' `_dir.toml` files, which each one names among its own.
        for name in ["x", "y", "z"] {
            write(
                &root,
                &format!("content/docs/{name}.md"),
                &format!("---\ntitle: {name}\n---\n{name}\n"),
            );
        }
        let mut session = session(&root, false);
        rebuild_and_recycle(&mut session, &BTreeSet::new());
        let steps: [(&str, Option<&str>); 5] = [
            ("content/c.md", Some("---\ntitle: C\n---\nC\n")),
            ("content/c.md", None),
            ("reuben.toml", Some("title = \"T2\"\n")),
            ("content/_dir.toml", Some("layout = \"default\"\n")),
            ("content/docs/_dir.toml", Some("layout = \"default\"\n")),
        ];
        for (rel, text) in steps {
            let named = named_files(&session);
            let before = session.work.files_looked + session.work.files_relooked;
            let path = root.join(rel);
            match text {
                Some(text) => write(&root, rel, text),
                None => std::fs::remove_file(&path).unwrap(),
            }
            let reused = session.work.pages_reused;
            rebuild_clean(&mut session, &BTreeSet::from([path]), rel);
            assert_eq!(session.work.pages_reused, reused, "{rel}: nothing taken");
            let own = session
                .state
                .as_ref()
                .unwrap()
                .nodes
                .values()
                .flat_map(|n| &n.own)
                .collect::<HashSet<_>>()
                .len();
            let looked = session.work.files_looked + session.work.files_relooked - before;
            assert!(
                looked <= named + own,
                "{rel}: looked at {looked} files, more than the {named} the look saw and {own} distinct own files"
            );
        }
    }

    /// Writes `rel` (or removes it, with no `text`), rebuilds checking against a clean render, and returns how many
    /// files the load read and how many pages it took from the last load.
    #[track_caller]
    fn loads_clean(session: &mut Incremental, rel: &str, text: Option<&str>) -> (usize, usize) {
        let root = session.root.clone();
        let path = root.join(rel);
        match text {
            Some(text) => write(&root, rel, text),
            None => std::fs::remove_file(&path).unwrap(),
        }
        let (read, reused) = (session.work.pages_read, session.work.pages_reused);
        rebuild_clean(session, &BTreeSet::from([path]), rel);
        (
            session.work.pages_read - read,
            session.work.pages_reused - reused,
        )
    }

    /// A site of `files` and two plain pages, `a` and `b`, under a default session, rebuilt twice so the second load
    /// is one that could take pages.
    fn class_site(files: &[(&str, &str)]) -> (assert_fs::TempDir, Incremental) {
        let tmp = assert_fs::TempDir::new().unwrap();
        let root = tmp.path();
        write(root, "layouts/default.html", "<main>{{ content }}</main>\n");
        write(root, "content/a.md", "---\ntitle: A\n---\nA\n");
        write(root, "content/b.md", "---\ntitle: B\n---\nB\n");
        for (rel, text) in files {
            write(root, rel, text);
        }
        let mut session = session(root, false);
        rebuild_clean(&mut session, &BTreeSet::new(), "the first rebuild");
        (tmp, session)
    }

    #[test]
    fn a_page_that_binds_modules_is_taken_while_its_names_resolve_the_same() {
        let (tmp, mut session) = class_site(&[
            ("modules/m.rhai", "fn one() { 1 }\n"),
            ("modules/n.rhai", "fn one() { 10 }\n"),
            (
                "content/own.md",
                "---\ntitle: O\nmodules: [\"m\"]\n---\n{{ m::one() }}\n",
            ),
        ]);
        let root = tmp.path().to_path_buf();
        let a = |n: u32| format!("---\ntitle: A\n---\nA{n}\n");
        // Another page's edit reads only that page.
        assert_eq!(
            loads_clean(&mut session, "content/a.md", Some(&a(1))),
            (1, 2)
        );
        // The page's own edit reads it again.
        let own = "---\ntitle: O\nmodules: [{ path: n, as: m }]\n---\n{{ m::one() }}!\n";
        assert_eq!(
            loads_clean(&mut session, "content/own.md", Some(own)),
            (1, 2)
        );
        assert_eq!(
            loads_clean(&mut session, "content/a.md", Some(&a(2))),
            (1, 2)
        );
        // A module's edit changes no name, so no page is read.
        assert_eq!(
            loads_clean(&mut session, "modules/n.rhai", Some("fn one() { 20 }\n")),
            (0, 3)
        );
        // A module that goes leaves the page's name unresolved: the page is read again, and fails to load as it
        // would in a clean build.
        assert_eq!(loads_clean(&mut session, "modules/n.rhai", None), (1, 2));
        // And it comes back, resolving again.
        assert_eq!(
            loads_clean(&mut session, "modules/n.rhai", Some("fn one() { 30 }\n")),
            (1, 2)
        );
        assert!(root.join("modules/n.rhai").exists());
    }

    #[test]
    fn a_module_saved_between_the_look_and_the_load_renders_its_pages() {
        let (tmp, mut session) = class_site(&[
            ("modules/m.rhai", "fn one() { 1 }\n"),
            (
                "content/own.md",
                "---\ntitle: O\nmodules: [\"m\"]\n---\n{{ m::one() }}\n",
            ),
        ]);
        let root = tmp.path().to_path_buf();
        let hook_root = root.clone();
        session.between_look_and_load = Some(Box::new(move || {
            write(&hook_root, "modules/m.rhai", "fn one() { 22222 }\n");
        }));
        let rebuilt = session.rebuild(&BTreeSet::new());
        // A clean build renders the new module's `22222`; so must the rebuild.
        assert_clean(
            &rebuilt,
            &root,
            "a module saved between the look and the load",
        );
    }

    #[test]
    fn a_draft_is_taken_while_its_own_files_are_unchanged() {
        let (_tmp, mut session) = class_site(&[
            (
                "content/wip/index.md",
                "---\ntitle: W\ndraft: true\n---\nW\n",
            ),
            ("content/wip/x.md", "---\ntitle: X\n---\nX\n"),
            ("content/solo.md", "---\ntitle: S\ndraft: true\n---\nS\n"),
        ]);
        let a = |n: u32| format!("---\ntitle: A\n---\nA{n}\n");
        // An edit elsewhere takes all three drafts.
        assert_eq!(
            loads_clean(&mut session, "content/a.md", Some(&a(1))),
            (1, 4)
        );
        assert_eq!(
            loads_clean(&mut session, "content/a.md", Some(&a(2))),
            (1, 4)
        );
        // A draft's own edit reads it again.
        let x = "---\ntitle: X\n---\nX2\n";
        assert_eq!(
            loads_clean(&mut session, "content/wip/x.md", Some(x)),
            (1, 4)
        );
        assert_eq!(
            loads_clean(&mut session, "content/a.md", Some(&a(3))),
            (1, 4)
        );
        // The folder's `index.md` stops being a draft: its pages join the build, and leave it again.
        let published = "---\ntitle: W\n---\nW\n";
        let drafted = "---\ntitle: W\ndraft: true\n---\nW\n";
        assert_eq!(
            loads_clean(&mut session, "content/wip/index.md", Some(published)),
            (1, 4)
        );
        assert_eq!(
            loads_clean(&mut session, "content/wip/index.md", Some(drafted)),
            (1, 4)
        );
        assert_eq!(
            loads_clean(&mut session, "content/a.md", Some(&a(4))),
            (1, 4)
        );
        // A sidecar that comes to a draft is a new file, which reads every page.
        assert_eq!(
            loads_clean(&mut session, "content/solo.rhai", Some("let x = 1;\n")),
            (5, 0)
        );
        assert_eq!(
            loads_clean(&mut session, "content/a.md", Some(&a(5))),
            (1, 4)
        );
    }

    #[test]
    fn a_static_template_is_taken_while_its_own_files_are_unchanged() {
        let (_tmp, mut session) = class_site(&[
            (
                "static/feed.xml",
                "---\ntitle: F\n---\n<f>{{ page.title }}</f>\n",
            ),
            ("static/site.css", "body { color: red }\n"),
        ]);
        let a = |n: u32| format!("---\ntitle: A\n---\nA{n}\n");
        // Another page's edit reads only that page; the stylesheet, which isn't a template, is read every time.
        assert_eq!(
            loads_clean(&mut session, "content/a.md", Some(&a(1))),
            (2, 2)
        );
        assert_eq!(
            loads_clean(&mut session, "content/a.md", Some(&a(2))),
            (2, 2)
        );
        // The template's own edit reads it again.
        let feed = "---\ntitle: F2\n---\n<f>{{ page.title }}</f>\n";
        assert_eq!(
            loads_clean(&mut session, "static/feed.xml", Some(feed)),
            (2, 2)
        );
        assert_eq!(
            loads_clean(&mut session, "content/a.md", Some(&a(3))),
            (2, 2)
        );
        // A file that comes to `static/`, here the template's sidecar, reads every static file.
        assert_eq!(
            loads_clean(&mut session, "static/feed.rhai", Some("let x = 1;\n")),
            (3, 2)
        );
        assert_eq!(
            loads_clean(&mut session, "content/a.md", Some(&a(4))),
            (3, 2)
        );
    }

    /// The output entry of `rel` in `rebuilt`.
    fn bytes_of(rebuilt: &Rebuilt, rel: &str) -> Arc<[u8]> {
        let Ok((output, _)) = &rebuilt.result else {
            panic!("the rebuild failed");
        };
        match output.files.get(Path::new(rel)) {
            Some(crate::output::OutputFile::Bytes(bytes)) => Arc::clone(bytes),
            other => panic!("{rel}: {other:?}"),
        }
    }

    #[test]
    fn a_body_edit_writes_only_its_own_output_entry() {
        let (tmp, mut session) = bookkeeping_site();
        assert_eq!(session.work.entries_written, 2);
        let first = session.rebuild(&BTreeSet::new());
        assert_eq!(session.work.entries_written, 2, "nothing changed");
        write(
            tmp.path(),
            "content/a.md",
            "---\ntitle: A\n---\nA, edited\n",
        );
        let second = session.rebuild(&BTreeSet::from([tmp.path().join("content/a.md")]));
        assert_eq!(session.work.entries_written, 3);
        // The reused page hands on the very bytes it had, uncopied.
        assert!(Arc::ptr_eq(
            &bytes_of(&first, "b/index.html"),
            &bytes_of(&second, "b/index.html")
        ));
        assert!(!Arc::ptr_eq(
            &bytes_of(&first, "a/index.html"),
            &bytes_of(&second, "a/index.html")
        ));
        // A failed rebuild keeps no output, so the next good one writes every entry.
        write(
            tmp.path(),
            "content/a.md",
            "---\ntitle: A\n---\n{{ nope() }}\n",
        );
        session.rebuild(&BTreeSet::from([tmp.path().join("content/a.md")]));
        assert_eq!(session.work.entries_written, 3);
        write(tmp.path(), "content/a.md", "---\ntitle: A\n---\nA again\n");
        session.rebuild(&BTreeSet::from([tmp.path().join("content/a.md")]));
        assert_eq!(session.work.entries_written, 5);
    }

    /// A site that hashes its assets, with a stylesheet a page names, so the render lists stylesheets apart.
    #[test]
    fn a_body_edit_writes_only_its_own_entry_on_a_hashed_site() {
        let tmp = assert_fs::TempDir::new().unwrap();
        let root = tmp.path();
        write(root, "reuben.toml", "[assets]\nhash = true\n");
        write(
            root,
            "layouts/default.html",
            "<link rel=\"stylesheet\" href=\"{{ asset(\"site.css\") }}\"><main>{{ content }}</main>\n",
        );
        write(root, "static/site.css", "body { color: red }\n");
        write(root, "content/a.md", "---\ntitle: A\n---\nA\n");
        write(root, "content/b.md", "---\ntitle: B\n---\nB\n");
        write(root, "content/c.md", "---\ntitle: C\n---\nC\n");
        let mut session = session(root, false);
        session.rebuild(&BTreeSet::new());
        let before = session.work.entries_written;
        let stats = edit(
            &mut session,
            "content/b.md",
            "---\ntitle: B\n---\nB, edited\n",
        );
        assert_eq!(stats.rendered, 1);
        assert_eq!(session.work.entries_written - before, stats.rendered);
    }

    #[test]
    fn a_page_that_comes_goes_or_uses_new_files_prunes_prints() {
        let (_tmp, mut session) = bookkeeping_site();
        let mut retains = session.work.retains;
        let mut prunes = |session: &mut Incremental, rel: &str, text: Option<&str>| {
            match text {
                Some(text) => edit(session, rel, text),
                None => {
                    let path = session.root.join(rel);
                    std::fs::remove_file(&path).unwrap();
                    session.rebuild(&BTreeSet::from([path])).stats
                }
            };
            let pruned = session.work.retains > retains;
            retains = session.work.retains;
            pruned
        };
        assert!(prunes(
            &mut session,
            "content/c.md",
            Some("---\ntitle: C\n---\nC\n")
        ));
        assert!(prunes(&mut session, "content/c.md", None));
        let include = "---\ntitle: B\n---\n{{ include(\"note.md\") }}\n";
        assert!(prunes(&mut session, "content/b.md", Some(include)));
        assert!(!prunes(
            &mut session,
            "content/b.md",
            Some(&format!("{include}More\n"))
        ));
        assert!(prunes(
            &mut session,
            "content/b.md",
            Some("---\ntitle: B\n---\nB\n")
        ));
        // The include's print went with its last user.
        assert!(!session.prints.knows(&session.root.join("includes/note.md")));
    }

    #[test]
    fn serve_keeps_no_read_sites_but_still_warns() {
        let tmp = assert_fs::TempDir::new().unwrap();
        let root = tmp.path();
        write(root, "reuben.toml", ENABLE_MISSING_FIELD);
        write(
            root,
            "layouts/default.html",
            "<html><body>{{ page.titel }}{{ content }}</body></html>\n",
        );
        write(
            root,
            "content/a.md",
            "---\ntitle: A\n---\n{{ page.hero }}\n",
        );
        let render = RenderOptions {
            drafts: false,
            jobs: None,
        };
        let mut session = Incremental::new(root, LoadOptions::default(), render);
        let warned = [
            "no page has a field named `hero`",
            "no page has a field named `titel`; did you mean `title`?",
        ];
        let first = session.rebuild(&BTreeSet::new());
        assert_eq!(missing_fields(&first), warned);
        let state = session.state.as_ref().unwrap();
        assert!(!state.nodes.is_empty());
        for node in state.nodes.values() {
            assert!(node.reads.receivers.is_empty(), "{:#?}", node.reads);
        }

        write(
            root,
            "content/a.md",
            "---\ntitle: A\n---\n{{ page.hero }}!\n",
        );
        let reported = BTreeSet::from([root.join("content/a.md")]);
        let second = session.rebuild(&reported);
        assert_eq!(missing_fields(&second), warned);
    }
}
