//! `reuben explain`: every name in scope for one page, with the file and line that set it.
//!
//! Lines are looked up here, when explain runs, so a build never pays for them.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rhai::{Array, Dynamic, Map};

use crate::collections;
use crate::data;
use crate::error::{Error, ErrorKind};
use crate::layout::Layouts;
use crate::locate::{self, Format};
use crate::page::{self, SiteScopes};
use crate::script::collection::Collection;
use crate::script::modules::watch_failed_modules;
use crate::script::{IMPORTS_VAR, MODULES_VAR, SIDECAR_FNS_VAR, helpers, with_link_context};
use crate::site::{InstanceId, Page, Site, shared_dirs};

/// Where a name's value was set. A `line` is `None` when the file has no single line for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    FrontMatter {
        file: PathBuf,
        line: Option<usize>,
    },
    DirDefaults {
        file: PathBuf,
        line: Option<usize>,
    },
    Config {
        file: PathBuf,
        line: Option<usize>,
    },
    Data {
        file: PathBuf,
        line: Option<usize>,
    },
    Sidecar {
        file: PathBuf,
        line: Option<usize>,
    },
    /// A folder script, with the `_dir.toml` that names it.
    FolderScript {
        file: PathBuf,
        line: Option<usize>,
        named_by: PathBuf,
    },
    Module {
        file: PathBuf,
        line: Option<usize>,
    },
    Computed,
    Collection {
        name: String,
    },
    Helper,
    /// A generated page's item, or a field of it that set a `page` name. `from` is as written (`data.team`,
    /// `collections.blog`, `item.name`); `file` is the data file the item comes from, or the member's own source.
    Item {
        from: String,
        file: PathBuf,
    },
    /// A paginated file's page's `pager`, which splits `from`, as written.
    Pager {
        from: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    /// The Rhai debug form, cut to fit a table row.
    pub value: String,
    pub source: Source,
}

#[derive(Debug)]
pub struct Explanation {
    pub page: PathBuf,
    /// The explained page's address; empty for a `generate` file that makes no pages, which is explained itself.
    pub url: String,
    /// What a `generate` or `paginate` file makes, when it was named by its path; `None` for a page named by its URL
    /// and for any other file.
    pub made: Option<Made>,
    pub entries: Vec<Entry>,
    /// Errors in the page, its sidecar and folder scripts, its `_dir.toml` files, the includes and the data.
    pub errors: Vec<Error>,
}

/// The pages a `generate` or `paginate` file makes. The first is the one explained, when there is one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    pub kind: MadeKind,
    /// The list the pages come from, as written: `data.team` or `collections.blog`.
    pub from: String,
    /// How many items a `generate` file's list has, drafts included, which is more than its pages when an item
    /// makes none; `None` for a paginated file.
    pub items: Option<usize>,
    /// In the order the build lists them, drafts included: a `generate` file's in slug order, a paginated file's by
    /// number.
    pub pages: Vec<MadePage>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MadeKind {
    /// One page per item.
    Generate,
    /// The file's list split over numbered pages.
    Paginate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MadePage {
    /// The item's slug for a `generate` file, the page's number for a paginated one.
    pub label: String,
    pub url: String,
    /// Written only by `reuben build --drafts`.
    pub draft: bool,
}

const VALUE_WIDTH: usize = 60;

/// `page.*` names Reuben always sets itself, over any front matter of the same name.
const COMPUTED: [&str; 7] = [
    "url",
    "path",
    "slug",
    "collection",
    "collections",
    "toc",
    "terms",
];

impl Site {
    /// `page` is a source path (`content/blog/x.md`), a path under `content/` (`blog/x.md`) or a URL (`/blog/x/`).
    ///
    /// A `generate` file named by its path is explained as the first of its pages a build without drafts writes, or
    /// as its first page when only drafts make them, and as itself when it makes none; a paginated file as its page 1.
    /// Either way [`Explanation::made`] lists the file's pages. A page is explained in the build that writes it: a
    /// draft as `reuben build --drafts` would, any other page as a build without drafts.
    pub fn explain(&self, page: &str) -> Result<Explanation, Vec<Error>> {
        let Some(file) = self.find_page(page) else {
            return Err(self.not_found(page));
        };
        let query = page.trim();
        let by_path = !query.strip_prefix("./").unwrap_or(query).starts_with('/');
        let made = by_path.then(|| self.made_by(file)).flatten();
        let found = match &file.generator {
            Some(_) => {
                let mut made = self
                    .pages
                    .iter()
                    .filter(|p| p.source == file.source && p.instance.is_some());
                let first = made.clone().next();
                made.find(|p| !p.draft_excluded).or(first).unwrap_or(file)
            }
            None => file,
        };
        let mut texts = Texts::default();
        let mut errors = self.errors_for(found, by_path);
        let mut entries = Vec::new();

        // The page as the build that writes it sees it: with drafts, when it is one.
        let drafts = found.draft_excluded;
        match page::page_map(found, &self.config, &self.pre_block(found).toc, drafts) {
            Ok(map) => self.page_entries(found, &map, &mut texts, &mut entries),
            Err(e) => errors.push(e),
        }
        self.site_entries(&mut texts, &mut entries);
        self.data_entries(&mut entries);

        // The pages of the build that writes this one, as `render_into` takes them.
        let built: Vec<&Page> = self
            .pages
            .iter()
            .filter(|p| p.generator.is_none() && (drafts || !p.draft_excluded))
            .collect();
        let (collections, _, items) = collections::build_reusing(
            &built,
            &self.collections,
            &self.config,
            // Every collection is listed, so each is built in full, with the summaries and tocs a render can read. A
            // render that builds only the items a generator or paginated file reads builds this page's `item` and
            // `pager` the same, and no script can read the collections it leaves out.
            &if self.items_read.any() {
                self.items_read.with_every_collection()
            } else {
                collections::ItemsRead::default()
            },
            collections::Built::default(),
            drafts,
        );
        let taxonomies = self.taxonomies.build(
            &self.pages,
            |page| items.item(&page.source).cloned(),
            &self.items_read.taxonomies,
            &self.config,
            drafts,
        );
        for (name, value) in &collections {
            let count = value
                .clone()
                .try_cast::<Collection>()
                .map_or(0, |c| c.page_count());
            entries.push(Entry {
                name: format!("collections.{name}"),
                value: format!("{count} {}", if count == 1 { "page" } else { "pages" }),
                source: Source::Collection {
                    name: name.to_string(),
                },
            });
        }

        let lists = page::Lists {
            collections: &collections,
            taxonomies: &taxonomies,
        };
        self.item_entries(found, lists, &items, drafts, &mut entries);
        self.script_rows(found, &mut entries);

        // A page that binds a broken module or runs a broken folder script would only fail on its account, as
        // `render_page` skips it. A generator is a pattern for pages, which the build never renders.
        if found.generator.is_none()
            && !self.binds_failed_module(found)
            && !self.runs_failed_script(found)
        {
            let index = Arc::new(self.page_index(drafts));
            let scopes = SiteScopes {
                site: &self.site_map,
                data: crate::script::PageData::new(&self.data.value),
                collections: &collections,
                taxonomies: crate::script::PageTaxonomies::new(&taxonomies),
                pages: &index,
                items: &items,
                drafts,
            };
            let assets = self.asset_map(true);
            // As `render_page` does, scripts that ran into a data race run again with the page's own copies.
            let (built, reached_failed) = crate::script::retry::on_race(
                || {
                    watch_failed_modules(|| {
                        with_link_context(self.link_context(found, &index, &assets), || {
                            page::build_scope_counted(found, &self.engine, &self.config, &scopes)
                        })
                    })
                },
                |(built, _)| built.is_err(),
            );
            match built {
                // A sidecar that imports a broken module fails on the module's account, as the render does.
                Err(_) if reached_failed => {}
                // A sidecar that fails fails the render too, with the same error, so only a good one goes on.
                Ok((scope, pushed)) => {
                    self.script_entries(found, &scope, pushed, &mut texts, &mut entries);
                    let layouts = Layouts::new(
                        &self.root,
                        self.config.theme.as_deref(),
                        &self.config.ignore,
                    );
                    if let Err(e) = self.render_page(found, &scopes, &assets, &layouts)
                        && !self.in_broken_dir(found)
                    {
                        errors.extend(e.errors);
                    }
                    errors.extend(self.engine.take_include_failures(&|_| false));
                }
                Err(e) => errors.extend(e),
            }
            // A sidecar or block that failed only on a module that failed to compile added no error of its own.
            errors.extend(self.engine.take_module_failures());
        }
        self.module_entries(found, &mut entries);
        entries.push(Entry {
            name: "helpers".into(),
            value: helpers::NAMES.join(", "),
            source: Source::Helper,
        });

        Error::sort(&mut errors);
        Ok(Explanation {
            page: found.source.clone(),
            url: found.route.url.clone(),
            made,
            entries,
            errors,
        })
    }

    /// A page that failed to load isn't in the site, so what it failed with is the answer.
    fn not_found(&self, query: &str) -> Vec<Error> {
        let query = Path::new(query.strip_prefix("./").unwrap_or(query));
        let candidates = [self.root.join(query), self.root.join("content").join(query)];
        // An ignored file is no page because `ignore` says so, which the error names.
        if let Some(glob) = candidates
            .iter()
            .filter(|c| c.exists())
            .find_map(|c| self.config.ignore.ignores_at(&self.root, c))
        {
            return vec![Error::new(
                &self.root,
                ErrorKind::Ignored {
                    path: query.display().to_string(),
                    glob: glob.to_string(),
                },
            )];
        }
        let broken: Vec<Error> = self
            .load_errors
            .iter()
            .filter(|e| candidates.contains(&e.path))
            .cloned()
            .collect();
        // A folder script is code for the pages beneath the `_dir.toml` files that name it, whether or not it, or
        // their lists, load; its own errors come first.
        let real: Vec<PathBuf> = candidates
            .iter()
            .filter(|c| c.is_file())
            .map(|c| crate::site::real_path(c))
            .collect();
        let named_by: Vec<String> = self
            .script_names
            .iter()
            .filter(|(_, targets)| targets.iter().any(|t| real.contains(t)))
            .map(|(file, _)| {
                file.strip_prefix(&self.root)
                    .unwrap_or(file)
                    .display()
                    .to_string()
            })
            .collect();
        let mut errors = broken;
        if !named_by.is_empty() {
            errors.push(Error::new(
                &self.root,
                ErrorKind::FolderScript {
                    path: query.display().to_string(),
                    named_by,
                },
            ));
        }
        if errors.is_empty() {
            errors.push(Error::new(
                &self.root,
                ErrorKind::PageNotFound(query.display().to_string()),
            ));
        }
        errors
    }

    /// What a `generate` or `paginate` file makes; `None` for any other page.
    fn made_by(&self, file: &Page) -> Option<Made> {
        let (kind, from, items) = match (&file.generator, &file.paginate) {
            (Some(spec), _) => (
                MadeKind::Generate,
                spec.from.to_string(),
                Some(self.item_count(&spec.from)),
            ),
            (None, Some(spec)) => (MadeKind::Paginate, spec.from.to_string(), None),
            (None, None) => return None,
        };
        let pages = self
            .pages
            .iter()
            .filter(|p| p.source == file.source)
            .filter_map(|p| {
                let label = match kind {
                    MadeKind::Generate => p.instance.as_ref()?.slug.to_string(),
                    MadeKind::Paginate => p.pager.as_ref()?.number.to_string(),
                };
                Some(MadePage {
                    label,
                    url: p.route.url.clone(),
                    draft: p.draft_excluded,
                })
            })
            .collect();
        Some(Made {
            kind,
            from,
            items,
            pages,
        })
    }

    /// How many items a `generate` file's list has, drafts included, as the load expanded it: a list that can't be
    /// read has none.
    fn item_count(&self, from: &crate::frontmatter::Source) -> usize {
        use crate::frontmatter::Source;
        match from {
            Source::Data(keys) => {
                let mut count = 0;
                let _ = crate::generate::with_list(keys, &self.data, |items| count = items.len());
                count
            }
            Source::Taxonomy(name) => self.taxonomies.terms(name).map_or(0, <[_]>::len),
            // The load refuses `item.` in `generate.from`, so no file makes pages from one.
            Source::Item(_) => 0,
            // The load expands each file from the pages as loaded, so the pages other files make are no members.
            Source::Collection(name) => {
                crate::generate::collection(name, &self.pages, &self.collections).map_or(
                    0,
                    |members| {
                        members
                            .iter()
                            .filter(|p| {
                                p.instance.is_none()
                                    && p.pager.as_ref().is_none_or(|pager| pager.number.get() == 1)
                            })
                            .count()
                    },
                )
            }
        }
    }

    /// The load errors that belong to this page: its own files, the `_dir.toml` files above it, the modules it binds,
    /// the shared modules and includes, and the data. Errors in other pages and static files don't, nor do those on
    /// another page built from the same file. An error on an item or number that names no built page, such as an item
    /// left out for a missing field, belongs to the file, so it is shown when the file is explained by its path. An
    /// error with no item or number is the file's own, as page 1's are, so it is shown on every page of the file.
    fn errors_for(&self, page: &Page, file_explained: bool) -> Vec<Error> {
        let content = self.root.join("content");
        let rel_dir = page.rel.parent().unwrap_or(Path::new(""));
        let dir_files: Vec<PathBuf> = if page.from_static {
            Vec::new()
        } else {
            rel_dir
                .ancestors()
                .map(|d| content.join(d).join("_dir.toml"))
                .collect()
        };
        let shared: Vec<PathBuf> = ["modules", "includes"]
            .into_iter()
            .flat_map(|folder| shared_dirs(&self.root, &self.config, folder))
            .collect();
        // A module the page binds from beside a folder (`./discounts.rhai`) lives outside the shared folders.
        let registry = self.engine.module_registry();
        let bound: Vec<PathBuf> = page
            .modules
            .iter()
            .map(|b| registry.shown(&b.key))
            .collect();
        let data = self.root.join("data");
        let own = page.key().instance;
        let for_this_page = |e: &Error| {
            let Some(instance) = e.instance.as_deref().map(InstanceId::borrowed) else {
                return true;
            };
            Some(instance) == own
                || (file_explained
                    && !self
                        .pages
                        .iter()
                        .any(|p| p.source == e.path && p.key().instance == Some(instance)))
        };
        self.load_errors
            .iter()
            .filter(|e| for_this_page(e))
            .filter(|e| {
                e.path == page.source
                    || page.sidecar.as_ref() == Some(&e.path)
                    || page.scripts.contains(&e.path)
                    || dir_files.contains(&e.path)
                    || e.path.starts_with(&data)
                    || shared.iter().any(|d| e.path.starts_with(d))
                    || bound.contains(&e.path)
            })
            .cloned()
            .chain(collections::where_failures(&[page]))
            .collect()
    }

    /// The front matter names, then the computed ones, as the page's own scope has them. Collections give each page
    /// a `summary` too, but the page's scope only has one its front matter sets.
    fn page_entries(&self, page: &Page, map: &Map, texts: &mut Texts, out: &mut Vec<Entry>) {
        // A generated page's `generate.title` and `generate.date` set its title and date from the item, over any
        // front matter.
        let spec = self.generator_of(page);
        let from_item: Vec<(&str, &str)> = spec
            .map(|spec| [("title", &spec.title), ("date", &spec.date)])
            .into_iter()
            .flatten()
            .filter_map(|(key, field)| Some((key, field.as_deref()?)))
            .collect();
        for (key, file) in page.front_matter_sources.iter() {
            let path: Vec<&str> = key.split('.').collect();
            if COMPUTED.contains(&key.as_str()) || from_item.iter().any(|(k, _)| k == key) {
                continue;
            }
            let Some(value) = lookup(map, &path) else {
                continue;
            };
            let own = *file == page.source;
            let line = if own {
                texts.get(file).and_then(|t| front_matter_line(t, key))
            } else {
                texts.line(file, Format::Toml, key)
            };
            let file = file.clone();
            let source = if own {
                Source::FrontMatter { file, line }
            } else {
                Source::DirDefaults { file, line }
            };
            out.push(entry(format!("page.{key}"), &value, source));
        }
        if let Some((_, file)) = self.item_origin(page) {
            // A member's field may come from a `_dir.toml` above it rather than its own front matter.
            let member = match page.instance.as_deref().map(|i| &i.item) {
                Some(crate::site::InstanceItem::Member(source)) => self
                    .pages
                    .iter()
                    .find(|p| p.source == *source && p.instance.is_none()),
                _ => None,
            };
            for (key, field) in from_item {
                if let Some(value) = lookup(map, &[key]) {
                    let file = member
                        .and_then(|m| m.front_matter_sources.get(field))
                        .unwrap_or(&file)
                        .clone();
                    let source = Source::Item {
                        from: format!("item.{field}"),
                        file,
                    };
                    out.push(entry(format!("page.{key}"), &value, source));
                }
            }
        }
        // `draft` is computed only when no front matter sets it: a page can be drafted by its folder.
        let draft = (!page.front_matter_sources.contains_key("draft")).then_some("draft");
        for key in draft.into_iter().chain(COMPUTED) {
            if let Some(value) = lookup(map, &[key]) {
                out.push(entry(format!("page.{key}"), &value, Source::Computed));
            }
        }
    }

    fn site_entries(&self, texts: &mut Texts, out: &mut Vec<Entry>) {
        let params = self
            .config
            .sources
            .keys()
            .filter(|k| *k == "params" || k.starts_with("params."));
        for key in ["title", "base_url"]
            .into_iter()
            .chain(params.map(String::as_str))
        {
            let path: Vec<&str> = key.split('.').collect();
            let Some(value) = lookup(&self.site_map, &path) else {
                continue;
            };
            let source = match self.config.sources.get(key) {
                // A key an include table supplied is found by its path inside that file.
                Some(file) => Source::Config {
                    file: file.clone(),
                    line: texts.line(
                        file,
                        Format::Toml,
                        self.config
                            .source_paths
                            .get(key)
                            .map_or(key, String::as_str),
                    ),
                },
                // Not set by any file: the built-in default.
                None => Source::Computed,
            };
            out.push(entry(format!("site.{key}"), &value, source));
        }
    }

    /// One entry per data file, named by where the file nests.
    fn data_entries(&self, out: &mut Vec<Entry>) {
        let dir = self.root.join("data");
        let files: BTreeMap<Vec<String>, &PathBuf> = self
            .data
            .sources
            .values()
            .map(|file| (data::key_for(&dir, file), file))
            .collect();
        for (keys, file) in files {
            let path: Vec<&str> = keys.iter().map(String::as_str).collect();
            if let Some(value) = lookup(&self.data.value, &path) {
                let source = Source::Data {
                    file: file.clone(),
                    line: None,
                };
                out.push(entry(format!("data.{}", keys.join(".")), &value, source));
            }
        }
    }

    /// The `generate` table of the file a generated page was made from.
    fn generator_of(&self, page: &Page) -> Option<&crate::frontmatter::GenerateSpec> {
        page.instance.as_ref()?;
        self.pages
            .iter()
            .find(|p| p.source == page.source && p.generator.is_some())
            .and_then(|p| p.generator.as_deref())
    }

    /// Where a generated page's item comes from: its list as written, and the data file that list is read from, or
    /// the member's own source.
    fn item_origin(&self, page: &Page) -> Option<(String, PathBuf)> {
        let instance = page.instance.as_ref()?;
        let spec = self.generator_of(page)?;
        let file = match (&instance.item, &spec.from) {
            (crate::site::InstanceItem::Member(source), _) => source.clone(),
            (_, crate::frontmatter::Source::Data(keys)) => {
                let list = keys.join(".");
                // A map's entries can come from a folder of files, one each, and an array's items all come from one.
                let own = instance
                    .key
                    .clone()
                    .into_immutable_string()
                    .ok()
                    .map(|key| format!("{list}.{key}"));
                own.iter()
                    .chain([&list])
                    .find_map(|path| self.data_file(path))
                    .unwrap_or_else(|| self.root.join("data"))
            }
            // A term comes from the pages under `content/` that carry it.
            (
                _,
                crate::frontmatter::Source::Collection(_) | crate::frontmatter::Source::Taxonomy(_),
            ) => self.root.join("content"),
            // The load refuses `item.` in `generate.from`, so no page has an item from one.
            (_, crate::frontmatter::Source::Item(_)) => return None,
        };
        Some((spec.from.to_string(), file))
    }

    /// The data file that sets the value at the dotted `path` under `data`, or a value in it or around it. The files
    /// record the values they set by path, and no two files set values at one path.
    fn data_file(&self, path: &str) -> Option<PathBuf> {
        let nests = |outer: &str, inner: &str| {
            inner
                .strip_prefix(outer)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        };
        self.data
            .sources
            .iter()
            .find(|(key, _)| nests(path, key) || nests(key, path))
            .map(|(_, file)| file.clone())
    }

    /// A generated page's `item` and `item_key`, and a paginated file's page's `pager`, as the render that writes the
    /// page sees them.
    fn item_entries(
        &self,
        page: &Page,
        lists: page::Lists<'_>,
        items: &collections::Built,
        drafts: bool,
        out: &mut Vec<Entry>,
    ) {
        if let (Some(instance), Some((from, file))) = (&page.instance, self.item_origin(page)) {
            let item = match &instance.item {
                crate::site::InstanceItem::Data(value) => value.clone(),
                crate::site::InstanceItem::Member(source) => items
                    .item(source)
                    .map_or(Dynamic::UNIT, |map| map.clone().into()),
                crate::site::InstanceItem::Term { taxonomy, slug } => {
                    crate::taxonomy::term_in(lists.taxonomies, taxonomy, slug)
                        .unwrap_or(Dynamic::UNIT)
                }
            };
            let source = Source::Item { from, file };
            out.push(entry("item".into(), &item, source.clone()));
            out.push(entry("item_key".into(), &instance.key, source));
        }
        if let (Some(pager), Some(value)) = (&page.pager, page::pager_value(page, lists, drafts)) {
            let source = Source::Pager {
                from: pager.set.spec.from.to_string(),
            };
            out.push(entry("pager".into(), &value.into(), source));
        }
    }

    /// The `_dir.toml` above `page` whose `scripts` names `script`; only one on a page's path can.
    fn named_by(&self, page: &Page, script: &Path) -> PathBuf {
        let mut naming: Vec<&PathBuf> = self
            .dir_scripts
            .iter()
            .filter(|(file, list)| {
                list.iter().any(|s| s == script)
                    && file.parent().is_some_and(|d| page.source.starts_with(d))
            })
            .map(|(file, _)| file)
            .collect();
        naming.sort();
        naming
            .pop()
            .cloned()
            .expect("a page's folder scripts come from the `_dir.toml` files above it")
    }

    /// The page's folder scripts in the order they run, listed whether or not they ran.
    fn script_rows(&self, page: &Page, out: &mut Vec<Entry>) {
        let count = page.scripts.len();
        for (i, file) in page.scripts.iter().enumerate() {
            out.push(Entry {
                name: "scripts".to_string(),
                value: format!("{} of {count}", i + 1),
                source: Source::FolderScript {
                    file: file.clone(),
                    line: None,
                    named_by: self.named_by(page, file),
                },
            });
        }
    }

    /// The variables and functions the page's folder scripts and sidecar leave in `scope`. A variable is credited to
    /// the last script that declares it, and a function to the last that defines it, which is the one blocks and
    /// layouts call.
    fn script_entries(
        &self,
        page: &Page,
        scope: &rhai::Scope<'static>,
        pushed: usize,
        texts: &mut Texts,
        out: &mut Vec<Entry>,
    ) {
        let chain: Vec<(&Path, Option<PathBuf>)> = page
            .scripts
            .iter()
            .map(|s| (s.as_path(), Some(self.named_by(page, s))))
            .chain(page.sidecar.as_deref().map(|s| (s, None)))
            .collect();
        if chain.is_empty() {
            return;
        }
        let source = |file: &Path, named_by: &Option<PathBuf>, line: Option<usize>| match named_by {
            Some(named_by) => Source::FolderScript {
                file: file.to_path_buf(),
                line,
                named_by: named_by.clone(),
            },
            None => Source::Sidecar {
                file: file.to_path_buf(),
                line,
            },
        };
        // The scope starts with the `pushed` names Reuben sets, which are listed by where they come from. A name
        // declared twice keeps its last value.
        let mut variables: Vec<(&str, Dynamic)> = Vec::new();
        let set = scope.iter().skip(pushed).filter(|(name, ..)| {
            *name != MODULES_VAR && *name != IMPORTS_VAR && *name != SIDECAR_FNS_VAR
        });
        for (name, _, value) in set {
            variables.retain(|(earlier, _)| *earlier != name);
            variables.push((name, value));
        }
        for (name, value) in variables {
            // A script that declares `item`, `item_key` or `pager` again hides Reuben's from blocks and layouts.
            out.retain(|e| {
                e.name != name || !matches!(e.source, Source::Item { .. } | Source::Pager { .. })
            });
            let found = chain.iter().rev().find_map(|(file, named_by)| {
                let line = texts.get(file).and_then(|t| locate::let_line(t, name))?;
                Some(source(file, named_by, Some(line)))
            });
            let (file, named_by) = chain.last().expect("the chain isn't empty");
            let source = found.unwrap_or_else(|| source(file, named_by, None));
            out.push(entry(name.to_string(), &value, source));
        }
        // A function that clashes with a built-in helper stays with its script's own code, so no block can call it,
        // and a private one with its script. A later public one replaces an earlier one of the same name and arity.
        let natives = self.engine.natives();
        let mut functions: Vec<((String, usize), locate::FnDecl, Source)> = Vec::new();
        for (file, named_by) in &chain {
            let Some(text) = texts.get(file) else {
                continue;
            };
            let callable = locate::fn_decls(text).into_iter().filter(|decl| {
                !helpers::clashes_with_helper(natives, &decl.name, decl.params.len())
            });
            for decl in callable {
                let key = (decl.name.clone(), decl.params.len());
                let at = source(file, named_by, Some(decl.line));
                match functions.iter_mut().find(|(k, ..)| *k == key) {
                    // A later private function doesn't reach blocks, so the earlier public one still does.
                    Some((_, prev, _)) if decl.private && !prev.private => {}
                    Some(slot) => *slot = (key, decl, at),
                    None => functions.push((key, decl, at)),
                }
            }
        }
        for ((name, arity), decl, source) in functions {
            out.push(Entry {
                name: format!("{name}/{arity}"),
                value: if decl.private {
                    format!("({}) (private)", decl.params.join(", "))
                } else {
                    format!("({})", decl.params.join(", "))
                },
                source,
            });
        }
    }

    /// The public functions of the modules the page binds, as `alias::name/arity`. A module the site overrides is read
    /// from the file that wins, and one the page doesn't bind isn't listed.
    fn module_entries(&self, page: &Page, out: &mut Vec<Entry>) {
        let registry = self.engine.module_registry();
        let mut functions: Vec<(String, String, usize, Entry)> = Vec::new();
        for binding in page.modules.iter() {
            let file = registry.shown(&binding.key);
            let Ok(text) = fs::read_to_string(&file) else {
                continue;
            };
            for decl in locate::fn_decls(&text)
                .into_iter()
                .filter(|decl| !decl.private)
            {
                let arity = decl.params.len();
                let entry = Entry {
                    name: format!("{}::{}/{arity}", binding.alias, decl.name),
                    value: format!("({})", decl.params.join(", ")),
                    source: Source::Module {
                        file: file.clone(),
                        line: Some(decl.line),
                    },
                };
                functions.push((binding.alias.clone(), decl.name, arity, entry));
            }
        }
        functions.sort_by(|a, b| (&a.0, &a.1, a.2).cmp(&(&b.0, &b.1, b.2)));
        out.extend(functions.into_iter().map(|(.., entry)| entry));
    }
}

fn entry(name: String, value: &Dynamic, source: Source) -> Entry {
    Entry {
        name,
        value: show(value),
        source,
    }
}

/// The value in Rhai's debug form. One too long for a row is cut, and a long array or map is counted instead.
fn show(value: &Dynamic) -> String {
    let text = format!("{value:?}");
    if text.chars().count() <= VALUE_WIDTH {
        return text;
    }
    if let Some(items) = value.read_lock::<Array>() {
        return format!("[{} items]", items.len());
    }
    if let Some(entries) = value.read_lock::<Map>() {
        return format!("#{{{} keys}}", entries.len());
    }
    text.chars().take(VALUE_WIDTH - 1).chain(['…']).collect()
}

/// The value at `path` inside nested maps.
fn lookup(map: &Map, path: &[&str]) -> Option<Dynamic> {
    let (first, rest) = path.split_first()?;
    let mut value = map.get(*first)?.clone();
    for key in rest {
        value = value.try_cast::<Map>()?.get(*key)?.clone();
    }
    Some(value)
}

/// The line of `key` in a page file, counting the delimiter line the front matter starts after.
fn front_matter_line(src: &str, key: &str) -> Option<usize> {
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let mut lines = src.lines();
    let delimiter = lines.next()?;
    let format = match delimiter {
        "---" => Format::Yaml,
        "+++" => Format::Toml,
        _ => return None,
    };
    let block: Vec<&str> = lines.take_while(|l| *l != delimiter).collect();
    locate::line_of(&block.join("\n"), format, key).map(|line| line + 1)
}

/// File contents, read once each and only when a line is wanted.
#[derive(Default)]
struct Texts(HashMap<PathBuf, Option<String>>);

impl Texts {
    fn get(&mut self, file: &Path) -> Option<&str> {
        self.0
            .entry(file.to_path_buf())
            .or_insert_with(|| fs::read_to_string(file).ok())
            .as_deref()
    }

    fn line(&mut self, file: &Path, format: Format, key: &str) -> Option<usize> {
        self.get(file)
            .and_then(|text| locate::line_of(text, format, key))
    }
}
