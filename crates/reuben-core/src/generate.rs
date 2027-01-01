//! The pages a `generate` file makes: one per item of the list its table names, each a copy of the file with its own
//! address, slug, title and date.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use rhai::{Array, Dynamic, Map};

use crate::address::{Facts, Pattern, check_slug, civil_date};
use crate::collections::{Def, Defs};
use crate::config::Config;
use crate::data::SiteData;
use crate::error::{Error, ErrorKind};
use crate::frontmatter::{GenerateSpec, Source};
use crate::route::route_for_address;
use crate::script::FailedData;
use crate::site::{
    Instance, InstanceId, InstanceItem, Page, PageRedirects, PagerRef, check_file_names,
    page_redirects,
};
use crate::taxonomy::{Taxonomies, Term};

/// `pages` with the pages each `generate` file among them makes right after it, in slug order, each item's numbered
/// pages right after its page when the file pairs `generate` with `paginate`, and the numbered pages of each `paginate`
/// file right after its own page, in number order, which gets its pager; every problem with a source, an item or an
/// address is added to `errors`. Every file is expanded from the pages as loaded, so neither kind sees the pages the
/// other makes.
pub(crate) fn expand_all(
    pages: Vec<Page>,
    data: &SiteData,
    defs: &Defs,
    config: &Config,
    taxonomies: &Taxonomies,
    errors: &mut Vec<Error>,
) -> Vec<Page> {
    let mut marked = Vec::new();
    let pages = expand_all_marked(pages, data, defs, config, taxonomies, &mut marked);
    errors.extend(marked.into_iter().map(|(e, _)| e));
    pages
}

/// The first page of each load that expands its `generate` and `paginate` files, for tests that count them.
#[cfg(test)]
pub(crate) static EXPANDED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// An item of a `generate` file's source, by where it is in the source rather than by its slug.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UnmadeItem {
    /// A map's entry, by its key.
    Key(Box<str>),
    /// An array's item, by its index from 0.
    Index(usize),
    /// A collection's member, by its file.
    Member(PathBuf),
}

/// An error, with the item of a `generate` file's source it is on when that item made no page, so the error has no
/// slug to name it by; `None` for any other error, one on the whole source included.
pub(crate) type MarkedError = (Error, Option<UnmadeItem>);

/// What `expand_all` does, with each error marked.
pub(crate) fn expand_all_marked(
    mut pages: Vec<Page>,
    data: &SiteData,
    defs: &Defs,
    config: &Config,
    taxonomies: &Taxonomies,
    errors: &mut Vec<MarkedError>,
) -> Vec<Page> {
    use rayon::prelude::*;
    #[cfg(test)]
    EXPANDED
        .lock()
        .unwrap()
        .extend(pages.first().map(|p| p.source.clone()));
    let made: Vec<Expanded> = pages
        .par_iter()
        .enumerate()
        .filter(|(_, p)| p.generator.is_some() || p.paginate.is_some())
        .map(|(at, page)| {
            // A file that pairs `generate` with `paginate` makes its items' pages, which `paginate` splits.
            if page.generator.is_none()
                && let Some((pager, pages, errors)) =
                    crate::paginate::expand(page, data, &pages, defs, config, taxonomies)
            {
                return Expanded {
                    at,
                    pager: Some(pager),
                    pages,
                    errors: errors.into_iter().map(|e| (e, None)).collect(),
                };
            }
            let (pages, errors) = expand(page, data, &pages, defs, config, taxonomies);
            Expanded {
                at,
                pager: None,
                pages,
                errors,
            }
        })
        .collect();
    // Set on every load, so a page 1 taken from an earlier load never keeps the pager it had there.
    for made in &made {
        if let Some(pager) = &made.pager {
            pages[made.at].pager = Some(pager.clone());
        }
    }
    let count: usize = made.iter().map(|made| made.pages.len()).sum();
    if count == 0 {
        errors.extend(made.into_iter().flat_map(|made| made.errors));
        return pages;
    }
    let mut out = Vec::with_capacity(pages.len() + count);
    let mut made = made.into_iter().peekable();
    for (i, page) in pages.into_iter().enumerate() {
        out.push(page);
        if let Some(made) = made.next_if(|made| made.at == i) {
            out.extend(made.pages);
            errors.extend(made.errors);
        }
    }
    out
}

/// What expanding the page at `at` gave: page 1's pager when it is paginated, the pages to insert after it, and the
/// problems found.
struct Expanded {
    at: usize,
    pager: Option<PagerRef>,
    pages: Vec<Page>,
    errors: Vec<MarkedError>,
}

/// The pages `generator` makes, one per item of its source, each followed by its numbered pages when `generator` pairs
/// `generate` with `paginate`, and every problem with the source or an item, marked. `pages` are the site's loaded
/// pages, which a collection source takes its members from, drafts included: a draft member's page is a draft too, so
/// the render decides whether it is built, as for any page. A term whose pages are all drafts makes a draft page in the
/// same way.
pub(crate) fn expand(
    generator: &Page,
    data: &SiteData,
    pages: &[Page],
    defs: &Defs,
    config: &Config,
    taxonomies: &Taxonomies,
) -> (Vec<Page>, Vec<MarkedError>) {
    let Some(spec) = generator.generator.as_deref() else {
        return (Vec::new(), Vec::new());
    };
    // The table was checked at load, and a pattern that doesn't parse is reported there.
    let Ok(pattern) = Pattern::parse(&spec.address) else {
        return (Vec::new(), Vec::new());
    };
    // Checked at load as the address is, so none fails here.
    let prev_patterns = spec
        .prev_address
        .iter()
        .flatten()
        .filter_map(|written| {
            let parsed = Pattern::parse(written);
            debug_assert!(
                parsed.is_ok(),
                "`generate.prev_address` `{written}` passed the load check but doesn't parse"
            );
            Some((parsed.ok()?, &**written))
        })
        .collect();
    let (folder_collection, collection_drafts_only) =
        crate::collections::public_name_if_built(&generator.rel, pages, defs, config);
    // A `paginate` table beside `generate` names a list in each item, which splits the item's page into pages.
    let paired = generator
        .paginate
        .as_ref()
        .and_then(|paginate| match &paginate.from {
            Source::Item(keys) => Some((paginate, &**keys)),
            _ => None,
        });
    let mut expansion = Expansion {
        generator,
        spec,
        pattern,
        prev_patterns,
        config,
        collection: folder_collection.into(),
        collection_drafts_only,
        list_keys: paired.map(|(_, keys)| keys),
        made: Vec::new(),
        errors: Vec::new(),
        slugs: HashMap::new(),
    };
    let found = match &spec.from {
        Source::Data(keys) => with_list(keys, data, |items| expansion.add_all(&items)),
        Source::Collection(name) => collection(name, pages, defs).map(|members| {
            let items: Vec<Item> = members.into_iter().map(Item::Member).collect();
            expansion.add_all(&items);
        }),
        Source::Taxonomy(name) => taxonomies.terms(name).map(|terms| {
            let items: Vec<Item> = terms.iter().map(|t| Item::Term(name, t)).collect();
            expansion.add_all(&items);
        }),
        // The load refuses `item.` in `generate.from`, so no file reaches here with one.
        Source::Item(_) => Ok(()),
    };
    if let Err(message) = found {
        expansion.errors.push((expansion.fail(None, message), None));
    }
    let Expansion {
        mut made,
        mut errors,
        ..
    } = expansion;
    made.sort_by(|a, b| a.0.slug.cmp(&b.0.slug));
    let Some((paginate, _)) = paired else {
        return (made.into_iter().map(|(page, _)| page).collect(), errors);
    };
    // Each item's page is followed by its numbered pages. A `paginate.address` that can't be read for an item fails
    // the same way on each of its pages, and much the same on each item, so it is one error on the file.
    let mut out = Vec::with_capacity(made.len());
    let mut unreadable: Vec<(String, String)> = Vec::new();
    for (mut page, list) in made {
        let numbered = crate::paginate::expand_item(&page, list, paginate, config);
        page.pager = Some(numbered.first);
        if let Some(why) = numbered.unreadable {
            let why = item_reason(why, &page);
            unreadable.push((page.slug.clone(), why));
        }
        errors.extend(numbered.errors.into_iter().map(|e| (e, None)));
        out.push(page);
        out.extend(numbered.pages);
    }
    if let Some((first, why)) = unreadable.first() {
        let written = paginate.address.as_deref().unwrap_or_default();
        let items = match unreadable.len() {
            1 => format!("item \"{first}\""),
            n => format!("{n} items, the first \"{first}\""),
        };
        let message = format!("`paginate.address` `{written}` can't be read for {items}: {why}");
        let e = Error::new(&generator.source, ErrorKind::Paginate(message));
        errors.push((e, None));
    }
    (out, errors)
}

/// Why `paginate.address` can't be read for an item's page, `why` as the address gives it, said so that it points to
/// the fix: an item's page has a date or a title from `generate.date` or `generate.title`.
fn item_reason(why: String, page: &Page) -> String {
    if why == crate::address::NO_DATE {
        return "the item's page has no `date` (set `generate.date`)".to_string();
    }
    let title = &page.front_matter.title;
    if why.starts_with("the title ") && crate::address::slugify(title).is_empty() {
        return format!(
            "the item's page has the title \"{title}\", which slugifies to nothing, so `:title` has no value (set \
             `generate.title` to a field that gives one)"
        );
    }
    why
}

/// One item of a `generate` or `paginate` source.
pub(crate) enum Item<'a> {
    /// A map's entry: its key and value.
    Entry(&'a str, &'a Dynamic),
    /// An array's item: its index and value.
    Indexed(usize, &'a Dynamic),
    /// A collection's member.
    Member(&'a Page),
    /// A term, with its taxonomy's name.
    Term(&'a str, &'a Term),
}

impl Item<'_> {
    /// How a message names the item before it has a slug.
    fn label(&self) -> String {
        match self {
            Item::Entry(key, _) => format!("\"{key}\""),
            Item::Indexed(i, _) => format!("[{i}]"),
            Item::Member(page) => format!("`{}`", page.rel.to_string_lossy().replace('\\', "/")),
            Item::Term(_, term) => format!("\"{}\"", term.slug),
        }
    }
}

/// How an error on an item is made from its message, by the table it is about: `generate` or `paginate`.
type Kind = fn(String) -> ErrorKind;

/// A named field of an item.
enum Field {
    Value(Dynamic),
    Missing,
    /// The item isn't a map, so it has no fields: what it is instead.
    NotAMap(&'static str),
}

struct Expansion<'g> {
    generator: &'g Page,
    spec: &'g GenerateSpec,
    pattern: Pattern,
    /// Each `generate.prev_address` pattern, with the pattern as written.
    prev_patterns: Vec<(Pattern, &'g str)>,
    config: &'g Config,
    /// The generated pages' `page.collection`, and whether its collection exists only through drafts.
    collection: Arc<str>,
    collection_drafts_only: bool,
    /// The path `paginate.from: item.<key>` names in each item, when the file pairs `generate` with `paginate`.
    list_keys: Option<&'g [Box<str>]>,
    /// Each page made, with its item's list when the file is paired.
    made: Vec<(Page, Box<[Dynamic]>)>,
    errors: Vec<MarkedError>,
    /// Each slug made so far, with the item that has it.
    slugs: HashMap<String, String>,
}

impl Expansion<'_> {
    /// An error on the generator, or on the page of the item with `slug`.
    fn fail(&self, slug: Option<&str>, message: String) -> Error {
        self.fail_in(ErrorKind::Generate, slug, message)
    }

    /// [`Expansion::fail`] for the table whose error `kind` makes.
    fn fail_in(&self, kind: Kind, slug: Option<&str>, message: String) -> Error {
        Error {
            instance: slug.map(|slug| Box::new(InstanceId::Item(slug.into()))),
            ..Error::new(&self.generator.source, kind(message))
        }
    }

    fn add_all(&mut self, items: &[Item]) {
        self.made.reserve(items.len());
        for item in items {
            self.add(item);
        }
    }

    /// Makes `item`'s page, or reports each of its problems.
    fn add(&mut self, item: &Item) {
        let spec = self.spec;
        // A member's fields are its page as scripts see it, read only when the table names one.
        let member = match item {
            Item::Member(page)
                if spec.slug.is_some() || spec.title.is_some() || spec.date.is_some() =>
            {
                // Front matter that scripts can't see is reported on the member itself.
                let Ok(map) = crate::page::where_map(page, self.config) else {
                    return;
                };
                Some(map)
            }
            _ => None,
        };
        let field = |name: &str| match item {
            Item::Member(_) => member
                .as_ref()
                .and_then(|m| m.get(name))
                .map_or(Field::Missing, |v| Field::Value(v.clone())),
            // `url`, `count` and `pages` are known only at render, and the load refuses a table that names them.
            Item::Term(_, term) => match name {
                "name" => Field::Value(term.name.as_str().into()),
                "slug" => Field::Value(term.slug.as_str().into()),
                _ => Field::Missing,
            },
            Item::Entry(_, value) | Item::Indexed(_, value) => {
                match value.is_map().then(|| value.read_lock::<Map>()).flatten() {
                    Some(map) => map
                        .get(name)
                        .map_or(Field::Missing, |v| Field::Value(v.clone())),
                    None => Field::NotAMap(kind(value)),
                }
            }
        };
        let unnamed =
            |message: String| format!("item {} of `{}`: {message}", item.label(), spec.from);

        let slug = match &spec.slug {
            Some(name) => match field(name) {
                Field::Value(v) => text(&v).ok_or_else(|| {
                    format!(
                        "its `{name}` is {}, but `generate.slug` takes text or a number",
                        kind(&v)
                    )
                }),
                Field::Missing => Err(format!(
                    "it has no field `{name}`, which `generate.slug` names"
                )),
                Field::NotAMap(what) => Err(format!(
                    "it is {what}, not a map, so it has no field `{name}` for `generate.slug`"
                )),
            },
            None => match item {
                Item::Entry(key, _) => Ok(key.to_string()),
                Item::Member(page) => Ok(page.slug.clone()),
                Item::Term(_, term) => Ok(term.slug.clone()),
                Item::Indexed(_, value) => text(value).ok_or_else(|| {
                    format!(
                        "it is {}, which can't be its own slug; set `generate.slug` to the item field that holds each slug",
                        kind(value)
                    )
                }),
            },
        };
        let slug = slug.and_then(|s| check_slug(&s).map(|()| s));

        // Each problem with the table whose error it is.
        let mut problems: Vec<(Kind, String)> = Vec::new();
        let list = self.list_keys.map(|keys| match item {
            Item::Entry(_, value) | Item::Indexed(_, value) => item_list(value, keys),
            // The load refuses a pairing over a collection, and over a taxonomy for now.
            Item::Member(_) | Item::Term(..) => Ok(Box::default()),
        });
        let list = match list {
            Some(Ok(list)) => Some(list),
            Some(Err(message)) => {
                problems.push((ErrorKind::Paginate, message));
                None
            }
            None => Some(Box::default()),
        };
        let title = match &spec.title {
            None => Some(self.generator.front_matter.title.clone()),
            Some(name) => match field(name) {
                Field::Value(v) => match text(&v) {
                    Some(title) if title.trim().is_empty() => {
                        problems.push((
                            ErrorKind::Generate,
                            format!(
                                "the item's `{name}` is empty text, but each page needs a title"
                            ),
                        ));
                        None
                    }
                    Some(title) => Some(title),
                    None => {
                        problems.push((ErrorKind::Generate, format!(
                            "the item's `{name}` is {}, but `generate.title` takes text or a number",
                            kind(&v)
                        )));
                        None
                    }
                },
                Field::Missing => {
                    problems.push((
                        ErrorKind::Generate,
                        format!("the item has no field `{name}`, which `generate.title` names"),
                    ));
                    None
                }
                Field::NotAMap(what) => {
                    problems.push((ErrorKind::Generate, format!(
                        "the item is {what}, not a map, so it has no field `{name}` for `generate.title`"
                    )));
                    None
                }
            },
        };
        let date = match &spec.date {
            None => Some(self.generator.front_matter.date.clone()),
            Some(name) => match field(name) {
                Field::Value(v) if v.is_string() => {
                    let written = v.to_string();
                    if civil_date(&written).is_some() {
                        Some(Some(written))
                    } else {
                        problems.push((ErrorKind::Generate, format!(
                            "can't read the item's `{name}` \"{written}\" as a date for `generate.date`"
                        )));
                        None
                    }
                }
                Field::Value(v) => {
                    problems.push((ErrorKind::Generate, format!(
                        "the item's `{name}` is {}, but `generate.date` takes a date written as text",
                        kind(&v)
                    )));
                    None
                }
                Field::Missing => {
                    problems.push((
                        ErrorKind::Generate,
                        format!("the item has no field `{name}`, which `generate.date` names"),
                    ));
                    None
                }
                Field::NotAMap(what) => {
                    problems.push((ErrorKind::Generate, format!(
                        "the item is {what}, not a map, so it has no field `{name}` for `generate.date`"
                    )));
                    None
                }
            },
        };
        // An item without a slug has its other problems reported too, named as its slug problem is.
        let slug = match slug {
            Ok(slug) => slug,
            Err(message) => {
                // Marked with the item, as no slug names it, so they don't read as errors on the whole source.
                let unmade = match item {
                    Item::Entry(key, _) => UnmadeItem::Key((*key).into()),
                    Item::Indexed(i, _) => UnmadeItem::Index(*i),
                    Item::Member(page) => UnmadeItem::Member(page.source.clone()),
                    Item::Term(_, term) => UnmadeItem::Key(term.slug.as_str().into()),
                };
                let slug_problem = (ErrorKind::Generate as Kind, message);
                for (kind, message) in std::iter::once(slug_problem).chain(problems) {
                    let e = self.fail_in(kind, None, unnamed(message));
                    self.errors.push((e, Some(unmade.clone())));
                }
                return;
            }
        };
        // An item whose slug another item has is dropped, with its other problems reported as it is named.
        if let Some(prev) = self.slugs.get(&slug) {
            let message =
                format!("it has the same slug as item {prev}; each item needs a slug of its own");
            let same = (ErrorKind::Generate as Kind, message);
            for (kind, message) in std::iter::once(same).chain(problems) {
                let e = self.fail_in(kind, Some(&slug), unnamed(message));
                self.errors.push((e, None));
            }
            return;
        }
        self.slugs.insert(slug.clone(), item.label());
        let (Some(title), Some(date), Some(list)) = (title, date, list) else {
            for (kind, message) in problems {
                let e = self.fail_in(kind, Some(&slug), message);
                self.errors.push((e, None));
            }
            return;
        };

        let generator = self.generator;
        let facts = Facts {
            slug: &slug,
            filename: &generator.slug,
            title: &title,
            date: date.as_deref(),
            rel_dir: generator.rel.parent().unwrap_or(std::path::Path::new("")),
            categories: None,
            number: None,
        };
        let route = self.pattern.expand(&facts).and_then(|address| {
            let route = route_for_address(&address);
            check_file_names(&route.file).map(|()| route)
        });
        let route = match route {
            Ok(route) => route,
            Err(e) => {
                let message = format!("`generate.address` `{}`: {e}", spec.address);
                let e = self.fail(Some(&slug), message);
                self.errors.push((e, None));
                return;
            }
        };
        let redirects = self.redirects(&facts, &route.file);
        let (value, key, draft) = match item {
            Item::Entry(key, value) => (
                InstanceItem::Data((*value).clone()),
                Dynamic::from(key.to_string()),
                false,
            ),
            Item::Indexed(i, value) => (
                InstanceItem::Data((*value).clone()),
                Dynamic::from(i64::try_from(*i).unwrap_or(i64::MAX)),
                false,
            ),
            Item::Member(page) => (
                InstanceItem::Member(page.source.clone()),
                Dynamic::from(page.rel.to_string_lossy().replace('\\', "/")),
                page.draft_excluded,
            ),
            Item::Term(taxonomy, term) => (
                InstanceItem::Term {
                    taxonomy: (*taxonomy).into(),
                    slug: term.slug.as_str().into(),
                },
                Dynamic::from(term.slug.clone()),
                term.carriers.iter().all(|c| c.draft),
            ),
        };
        let mut front_matter = generator.front_matter.clone();
        front_matter.title = title;
        front_matter.date = date;
        self.made.push((
            Page {
                kind: generator.kind,
                from_static: generator.from_static,
                source: generator.source.clone(),
                front_matter,
                body: Arc::clone(&generator.body),
                body_line: generator.body_line,
                rel: generator.rel.clone(),
                sidecar: generator.sidecar.clone(),
                scripts: Arc::clone(&generator.scripts),
                route,
                instance: Some(Arc::new(Instance {
                    slug: slug.as_str().into(),
                    item: value,
                    key,
                    collection: Arc::clone(&self.collection),
                    collection_drafts_only: self.collection_drafts_only,
                })),
                slug,
                dated: false,
                redirects,
                front_matter_sources: Arc::clone(&generator.front_matter_sources),
                draft_excluded: generator.draft_excluded || draft,
                memberships: Default::default(),
                rules: generator.rules,
                pre_block: generator.pre_block.clone(),
                modules: generator.modules.clone(),
                // Only a file's own page is reused by a later load, and the generator stands for its pages there.
                own_modules: None,
                generator: None,
                paginate: None,
                pager: None,
                terms: None,
            },
            list,
        ));
    }
}

impl Expansion<'_> {
    /// The redirects to a page at `file` from each previous address pattern, read with the page's `facts`. A pattern
    /// that gives the page's own file is left out, and one that can't be read for this item, such as a date token on
    /// an item without a date, is noted, so the build can warn and the other items still redirect.
    fn redirects(&self, facts: &Facts, file: &std::path::Path) -> Option<Box<PageRedirects>> {
        let mut prev = Vec::new();
        let mut unknown = Vec::new();
        for (pattern, written) in &self.prev_patterns {
            let expanded = pattern.expand(facts).and_then(|address| {
                let from = route_for_address(&address).file;
                check_file_names(&from).map(|()| (address, from))
            });
            match expanded {
                // Only the exact file is dropped quietly; a variant of it in case or trailing dots is kept, gets no
                // redirect from `redirects::collect`, and is named by a warning.
                Ok((_, from)) if from == file => {}
                Ok((address, _)) => prev.push(address.into_boxed_str()),
                Err(e) => {
                    // The expansion's reason names "the address", which here is the previous address pattern.
                    let e = e.replacen("the address ", "the pattern ", 1);
                    unknown
                        .push(format!("`generate.prev_address` `{written}`: {e}").into_boxed_str());
                }
            }
        }
        page_redirects(Box::default(), prev.into(), unknown.into())
    }
}

/// Calls `f` with the items of the value at `keys` under `data`, unless the value comes from a data file that failed
/// to load, whose own error explains it.
pub(crate) fn with_list(
    keys: &[Box<str>],
    data: &SiteData,
    f: impl FnOnce(Vec<Item<'_>>),
) -> Result<(), String> {
    match data.value.get(&*keys[0]) {
        Some(value) => descend(value, keys, 1, data, f),
        None if failed_under(data, &keys[..1]) => Ok(()),
        None => Err(no_key(keys, 0)),
    }
}

/// [`with_list`] from `value`, the value at the first `depth` of `keys`. Each level is read under its own lock,
/// held while the levels below it are, so the items can borrow from it.
fn descend(
    value: &Dynamic,
    keys: &[Box<str>],
    depth: usize,
    data: &SiteData,
    f: impl FnOnce(Vec<Item<'_>>),
) -> Result<(), String> {
    if value.is::<FailedData>() {
        return Ok(());
    }
    if depth == keys.len() {
        if let Some(map) = value.is_map().then(|| value.read_lock::<Map>()).flatten() {
            let items = map
                .iter()
                .map(|(k, v)| Item::Entry(k.as_str(), v))
                .collect();
            f(items);
            return Ok(());
        }
        if let Some(array) = value
            .is_array()
            .then(|| value.read_lock::<Array>())
            .flatten()
        {
            let items = array
                .iter()
                .enumerate()
                .map(|(i, v)| Item::Indexed(i, v))
                .collect();
            f(items);
            return Ok(());
        }
        return Err(format!(
            "`from`: `{}` is {}, not an array or a map, so it has no items",
            dotted(keys),
            kind(value)
        ));
    }
    let Some(map) = value.is_map().then(|| value.read_lock::<Map>()).flatten() else {
        return Err(format!(
            "`from`: `{}` is {}, not a map, so it has no key `{}`",
            dotted(&keys[..depth]),
            kind(value),
            keys[depth]
        ));
    };
    match map.get(&*keys[depth]) {
        Some(next) => descend(next, keys, depth + 1, data, f),
        None if failed_under(data, &keys[..=depth]) => Ok(()),
        None => Err(no_key(keys, depth)),
    }
}

/// Whether a data file that failed to load would have set a value at or under `keys`.
fn failed_under(data: &SiteData, keys: &[Box<str>]) -> bool {
    data.failed.iter().any(|failed| {
        failed.len() >= keys.len() && failed.iter().zip(keys).all(|(a, b)| a.as_str() == &**b)
    })
}

fn no_key(keys: &[Box<str>], depth: usize) -> String {
    format!(
        "`from`: there is no `{}`, as `{}` has no key `{}`",
        dotted(keys),
        dotted(&keys[..depth]),
        keys[depth]
    )
}

fn dotted(keys: &[Box<str>]) -> String {
    std::iter::once("data")
        .chain(keys.iter().map(|k| &**k))
        .collect::<Vec<_>>()
        .join(".")
}

/// The members of the collection whose public name is `name`, in the order of `pages`, drafts included. A
/// collection is known when the config sets it up or a page is in it.
pub(crate) fn collection<'p>(
    name: &str,
    pages: &'p [Page],
    defs: &Defs,
) -> Result<Vec<&'p Page>, String> {
    let members = |def: &Def| {
        pages
            .iter()
            .filter(|p| p.memberships.keys.contains(&def.key))
            .collect::<Vec<_>>()
    };
    let mut known = Vec::new();
    for def in defs.iter() {
        let found = members(def);
        if def.name == name && (def.configured || !found.is_empty()) {
            return Ok(found);
        }
        if def.configured || !found.is_empty() {
            known.push(format!("`{}`", def.name));
        }
    }
    known.sort();
    known.dedup();
    Err(match known.as_slice() {
        [] => format!("`from`: there is no collection `{name}`; this site has none"),
        [one] => format!("`from`: there is no collection `{name}`; the one collection is {one}"),
        [rest @ .., last] => format!(
            "`from`: there is no collection `{name}`; the collections are {} and {last}",
            rest.join(", ")
        ),
    })
}

/// The list at `keys` in the data item `value`, which `paginate.from: item.<key>[.<key>…]` names: an array's items
/// in order, or a map's values in its keys' order, as a list in `data` is read. A value from a data file that failed
/// to load is an empty list, as that file's own error explains it.
fn item_list(value: &Dynamic, keys: &[Box<str>]) -> Result<Box<[Dynamic]>, String> {
    list_at(value, keys, 0)
}

/// [`item_list`] from `value`, the value at the first `depth` of `keys`.
fn list_at(value: &Dynamic, keys: &[Box<str>], depth: usize) -> Result<Box<[Dynamic]>, String> {
    if value.is::<FailedData>() {
        return Ok(Box::default());
    }
    let path = |to: usize| keys[..to].join(".");
    if depth == keys.len() {
        if let Some(map) = value.is_map().then(|| value.read_lock::<Map>()).flatten() {
            return Ok(map.values().cloned().collect());
        }
        if let Some(array) = value
            .is_array()
            .then(|| value.read_lock::<Array>())
            .flatten()
        {
            return Ok(array.iter().cloned().collect());
        }
        return Err(format!(
            "the item's `{}` is {}, but `paginate.from` takes a list (an array, or a map read as its values)",
            path(depth),
            kind(value)
        ));
    }
    let Some(map) = value.is_map().then(|| value.read_lock::<Map>()).flatten() else {
        return Err(match depth {
            0 => format!(
                "the item is {}, not a map, so it has no field `{}` for `paginate.from`",
                kind(value),
                keys[0]
            ),
            _ => format!(
                "the item's `{}` is {}, not a map, so it has no key `{}` for `paginate.from`",
                path(depth),
                kind(value),
                keys[depth]
            ),
        });
    };
    match map.get(&*keys[depth]) {
        Some(next) => list_at(next, keys, depth + 1),
        None if keys.len() == 1 => Err(format!(
            "the item has no field `{}`, which `paginate.from` names",
            keys[0]
        )),
        None if depth == 0 => Err(format!(
            "the item has no `{}`, as it has no field `{}`, which `paginate.from` names",
            path(keys.len()),
            keys[0]
        )),
        None => Err(format!(
            "the item has no `{}`, as its `{}` has no key `{}`, which `paginate.from` names",
            path(keys.len()),
            path(depth),
            keys[depth]
        )),
    }
}

/// An item's value as text, when it is text or a number.
fn text(value: &Dynamic) -> Option<String> {
    (value.is_string() || value.is_int() || value.is_float()).then(|| value.to_string())
}

/// What a value is, for a message.
fn kind(value: &Dynamic) -> &'static str {
    if value.is_map() {
        "a map"
    } else if value.is_array() {
        "an array"
    } else if value.is_string() {
        "text"
    } else if value.is_int() || value.is_float() {
        "a number"
    } else if value.is_bool() {
        "`true` or `false`"
    } else if value.is_unit() {
        "empty"
    } else {
        "a value of another kind"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_fs::prelude::*;

    fn expansions(dir: &std::path::Path) -> usize {
        EXPANDED
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.starts_with(dir))
            .count()
    }

    #[test]
    fn a_site_with_no_generate_or_paginate_file_expands_nothing() {
        let tmp = assert_fs::TempDir::new().unwrap();
        tmp.child("content/blog/a.md")
            .write_str("---\ntitle: A\ntags: [x]\n---\na\n")
            .unwrap();
        crate::site::Site::load(tmp.path()).unwrap();
        assert_eq!(expansions(tmp.path()), 0);
        // Nor does declaring a taxonomy make anything to expand.
        tmp.child("reuben.toml")
            .write_str("[taxonomies.tags]\n")
            .unwrap();
        crate::site::Site::load(tmp.path()).unwrap();
        assert_eq!(expansions(tmp.path()), 0);
        tmp.child("content/tags/term.md")
            .write_str(
                "---\ntitle: T\ngenerate: {from: taxonomies.tags, address: /tags/:slug/}\n---\nt\n",
            )
            .unwrap();
        crate::site::Site::load(tmp.path()).unwrap();
        assert_eq!(expansions(tmp.path()), 1);
    }
}
