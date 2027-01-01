//! The numbered pages of a `paginate` file: its own page is page 1, and each further page is a copy of it at its own
//! address, sharing the file's parts.

use std::num::NonZeroU32;
use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use rhai::{Array, Dynamic, Map};

use crate::address::{Facts, Pattern, page_stem};
use crate::collections::Defs;
use crate::config::Config;
use crate::data::SiteData;
use crate::error::{Error, ErrorKind};
use crate::frontmatter::{PaginateSpec, Source};
use crate::generate::{Item, collection, with_list};
use crate::page::Lists;
use crate::route::{Route, route_for_address};
use crate::script::collection::Collection;
use crate::site::{InstanceId, Page, PageRedirects, PagerRef, check_file_names, same_file};
use crate::taxonomy::Taxonomies;

/// What every page of one paginated file, or of one item of a file that pairs `generate` with `paginate`, shares: its
/// list and how it splits, in a build with drafts and one without.
#[derive(Debug)]
pub(crate) struct PagerSet {
    pub spec: Arc<PaginateSpec>,
    /// A data source's items, each as `generate` would give `item`, or an item's own list; empty for a collection,
    /// whose items are built with the collections at render.
    pub items: Box<[Dynamic]>,
    /// Every page's URL, page 1's first, as a build with drafts has them; a build without drafts has the first
    /// `published.pages`.
    pub urls: Box<[String]>,
    /// The split in a build without drafts.
    pub published: Split,
    /// The split in a build with drafts, which has at least as many items and pages.
    pub drafts: Split,
    /// Whether the file itself, or the item's page, is hidden from builds without drafts, which its numbered pages
    /// may be as well only because a draft member gives them items.
    pub draft_excluded: bool,
    /// Where a collection source's built list holds the file's own item, in a build without drafts and one with
    /// them, found by the first page that renders so the others needn't search the list. A set lives for one load,
    /// whose memberships are fixed, so a file whose item isn't in the list stays out of it for the set's life.
    own_item: [OnceLock<Option<usize>>; 2],
    /// `pager.urls` in a build without drafts and one with them, made by the first page that renders. Every page
    /// lists every URL, so each page's copy shares these strings instead of making its own.
    urls_value: [OnceLock<Array>; 2],
}

#[cfg(test)]
impl PagerSet {
    /// The set of a file with no items, for tests that need only a page's number.
    pub(crate) fn empty() -> Arc<Self> {
        let size = NonZeroU32::MIN;
        let split = Split::of(0, size);
        Arc::new(PagerSet {
            spec: Arc::new(PaginateSpec {
                from: Source::Collection("blog".into()),
                size,
                address: None,
            }),
            items: Box::default(),
            urls: Box::default(),
            published: split,
            drafts: split,
            draft_excluded: false,
            own_item: Default::default(),
            urls_value: Default::default(),
        })
    }
}

/// How many items a list has and how many pages they fill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Split {
    pub items: usize,
    /// At least 1: an empty list still has its file's own page.
    pub pages: NonZeroU32,
}

impl Split {
    fn of(items: usize, size: NonZeroU32) -> Self {
        let pages = items.div_ceil(size.get() as usize).max(1);
        let pages = u32::try_from(pages).unwrap_or(u32::MAX);
        Split {
            items,
            pages: NonZeroU32::new(pages).unwrap_or(NonZeroU32::MIN),
        }
    }
}

/// The fields of a page's `pager` but its items, in a build with or without drafts.
pub(crate) struct Fields<'a> {
    pub number: usize,
    pub count: usize,
    pub size: usize,
    pub total: usize,
    /// Every page's URL, page 1's first.
    pub urls: &'a [String],
}

impl Fields<'_> {
    /// Page `n`'s URL, or `""` when there is no page `n`, as for page 1's previous page.
    pub(crate) fn url(&self, n: usize) -> &str {
        n.checked_sub(1)
            .and_then(|i| self.urls.get(i))
            .map_or("", String::as_str)
    }
}

impl PagerRef {
    /// What the page sees as `pager` in a build with or without `drafts`. A collection source's items are the
    /// collection's built items, from `lists`, in its sort order and without the file's own item, whose `path` is
    /// `path`: a list never lists itself. A taxonomy source's are its terms, from `lists`.
    pub(crate) fn value(&self, path: &str, lists: Lists<'_>, drafts: bool) -> Map {
        let fields = self.fields(drafts);
        let items: Array =
            self.with_items(path, lists, drafts, |_, items| items.cloned().collect());
        let int = |n: usize| Dynamic::from_int(int(n));
        let url = |n: usize| Dynamic::from(fields.url(n).to_string());
        let mut map = Map::new();
        map.insert("items".into(), items.into());
        map.insert("number".into(), int(fields.number));
        map.insert("count".into(), int(fields.count));
        map.insert("size".into(), int(fields.size));
        map.insert("total".into(), int(fields.total));
        map.insert("prev".into(), url(fields.number - 1));
        map.insert("next".into(), url(fields.number + 1));
        map.insert("first".into(), url(1));
        map.insert("last".into(), url(fields.count));
        let urls = self.set.urls_value[usize::from(drafts)]
            .get_or_init(|| fields.urls.iter().map(|u| u.clone().into()).collect());
        map.insert("urls".into(), urls.clone().into());
        map
    }

    /// The page's `pager` fields but its items, in a build with or without `drafts`.
    pub(crate) fn fields(&self, drafts: bool) -> Fields<'_> {
        let set = &*self.set;
        let split = set.split(drafts);
        let count = split.pages.get() as usize;
        Fields {
            number: self.number.get() as usize,
            count,
            size: set.spec.size.get() as usize,
            total: split.items,
            urls: &set.urls[..count.min(set.urls.len())],
        }
    }

    /// Calls `f` with how many items the page shows and the items themselves, in order, as [`PagerRef::value`] lists
    /// them, without copying them.
    pub(crate) fn with_items<R>(
        &self,
        path: &str,
        lists: Lists<'_>,
        drafts: bool,
        f: impl FnOnce(usize, &mut dyn Iterator<Item = &Dynamic>) -> R,
    ) -> R {
        let set = &*self.set;
        let size = set.spec.size.get() as usize;
        let start = (self.number.get() as usize - 1).saturating_mul(size);
        match &set.spec.from {
            // An item's own list is read at load, as a data source's is.
            Source::Data(_) | Source::Item(_) => {
                let items = set.items.get(start..).unwrap_or_default();
                let items = &items[..size.min(items.len())];
                f(items.len(), &mut items.iter())
            }
            // The built list can be shorter than the count at load, as a member whose item fails to build is left out
            // of it and reported on its own account.
            Source::Collection(name) => {
                let collection = lists
                    .collections
                    .get(name.as_ref())
                    .and_then(|c| c.read_lock::<Collection>());
                let Some(collection) = collection else {
                    return f(0, &mut std::iter::empty());
                };
                let list = &*collection;
                let own = set.own_item(list, path, drafts);
                let (range, skip) = window(list.len(), own, start, size);
                let len = range.len() - usize::from(skip.is_some_and(|s| range.contains(&s)));
                f(
                    len,
                    &mut range
                        .filter(|&i| Some(i) != skip)
                        .filter_map(|i| list.get(i)),
                )
            }
            // The terms some page in the build carries, as many as the count at load.
            Source::Taxonomy(name) => {
                let terms = lists
                    .taxonomies
                    .get(name.as_ref())
                    .and_then(|t| t.read_lock::<Array>());
                let Some(terms) = terms else {
                    return f(0, &mut std::iter::empty());
                };
                let items = terms.get(start..).unwrap_or_default();
                let items = &items[..size.min(items.len())];
                f(items.len(), &mut items.iter())
            }
        }
    }
}

/// `n` as a script integer.
pub(crate) fn int(n: usize) -> rhai::INT {
    rhai::INT::try_from(n).unwrap_or(rhai::INT::MAX)
}

impl PagerSet {
    /// The split in a build with or without `drafts`.
    pub(crate) fn split(&self, drafts: bool) -> Split {
        if drafts { self.drafts } else { self.published }
    }

    /// Where `list`, a collection source's built items, holds the file's own item, whose `path` is `path`. The place
    /// found first is checked before it is used again, and the list searched afresh if it no longer holds the item.
    /// That the item isn't in the list is trusted without a search: whether the file is a member is fixed when the
    /// set is made at load, and the set doesn't outlive that load.
    fn own_item(&self, list: &Collection, path: &str, drafts: bool) -> Option<usize> {
        let search = || list.iter().position(|item| is_at(item, path));
        let cell = &self.own_item[usize::from(drafts)];
        match cell.get() {
            Some(Some(i)) if list.get(*i).is_some_and(|item| is_at(item, path)) => Some(*i),
            Some(Some(_)) => search(),
            Some(None) => None,
            None => *cell.get_or_init(search),
        }
    }
}

/// The positions in a list of `len` items that hold the items from `start`, `size` of them, of the same list without
/// the item at `own`: a range, and the position in it to skip. The range steps one past `own` when `own` is before
/// it, and holds one more to make up for skipping `own` when `own` is inside it. It is clamped to the list.
fn window(
    len: usize,
    own: Option<usize>,
    start: usize,
    size: usize,
) -> (Range<usize>, Option<usize>) {
    let (from, skip) = match own {
        Some(own) if own < start => (start.saturating_add(1), None),
        Some(own) if own < start.saturating_add(size) => (start, Some(own)),
        _ => (start, None),
    };
    let to = from
        .saturating_add(size)
        .saturating_add(usize::from(skip.is_some()));
    (from.min(len)..to.min(len), skip)
}

/// Whether the collection item `item` is the page whose `path` is `path`.
fn is_at(item: &Dynamic, path: &str) -> bool {
    item.read_lock::<Map>()
        .and_then(|m| {
            m.get("path").and_then(|p| {
                p.read_lock::<rhai::ImmutableString>()
                    .map(|p| p.as_str() == path)
            })
        })
        .unwrap_or(false)
}

/// Page 1's pager, and pages 2 onwards of `page`, in number order, with every problem with the source or an
/// address. `pages` are the site's loaded pages, which a collection source takes its members from, drafts included,
/// and `page` itself left out: a list never lists itself. `None` when `page` isn't paginated.
pub(crate) fn expand(
    page: &Page,
    data: &SiteData,
    pages: &[Page],
    defs: &Defs,
    config: &Config,
    taxonomies: &Taxonomies,
) -> Option<(PagerRef, Vec<Page>, Vec<Error>)> {
    let spec = page.paginate.as_ref()?;
    let mut errors = Vec::new();
    let fail = |message: String| Error::new(&page.source, ErrorKind::Paginate(message));
    // A source that names nothing is reported, and one whose data failed to load reports itself; either way the file
    // still has its own page, with no items.
    let (items, published, all) = match &spec.from {
        Source::Data(keys) => {
            let mut values = Vec::new();
            let found = with_list(keys, data, |items| {
                values = items
                    .into_iter()
                    .filter_map(|item| match item {
                        Item::Entry(_, value) | Item::Indexed(_, value) => Some(value.clone()),
                        Item::Member(_) | Item::Term(..) => None,
                    })
                    .collect();
            });
            if let Err(message) = found {
                errors.push(fail(message));
            }
            let count = values.len();
            (values.into_boxed_slice(), count, count)
        }
        Source::Collection(name) => match collection(name, pages, defs) {
            Ok(members) => {
                let members = members.into_iter().filter(|m| m.source != page.source);
                let (published, all) = members.fold((0, 0), |(published, all), member| {
                    (published + usize::from(!member.draft_excluded), all + 1)
                });
                (Box::default(), published, all)
            }
            Err(message) => {
                errors.push(fail(message));
                (Box::default(), 0, 0)
            }
        },
        // A build without drafts lists only the terms some page in it carries.
        Source::Taxonomy(name) => match taxonomies.terms(name) {
            Ok(terms) => {
                let published = terms
                    .iter()
                    .filter(|t| t.carriers.iter().any(|c| !c.draft))
                    .count();
                (Box::default(), published, terms.len())
            }
            Err(message) => {
                errors.push(fail(message));
                (Box::default(), 0, 0)
            }
        },
        // The load refuses `item.` without `generate`, and `generate` expands a file that has both.
        Source::Item(_) => (Box::default(), 0, 0),
    };
    let published = Split::of(published, spec.size);
    let drafts = Split::of(all, spec.size);
    let split = Splits {
        items,
        published,
        drafts,
    };
    let made = numbered_pages(page, spec, split, config, InstanceId::Page);
    errors.extend(made.errors);
    if let Some(e) = made.unreadable {
        let written = spec.address.as_deref().unwrap_or_default();
        errors.push(fail(format!("`paginate.address` `{written}`: {e}")));
    }
    Some((made.first, made.pages, errors))
}

/// What pages 2 onwards of one item's page take from its list: the items, each as `item` would give it, and how they
/// split.
struct Splits {
    items: Box<[Dynamic]>,
    published: Split,
    drafts: Split,
}

/// Page 1's pager and pages 2 onwards of a file's own page or an item's, with the problems with their addresses.
pub(crate) struct Numbered {
    pub first: PagerRef,
    pub pages: Vec<Page>,
    /// A problem with a numbered page's address, on that page.
    pub errors: Vec<Error>,
    /// Why `paginate.address` can't be read for the page, which then has no numbered pages: the same for every page,
    /// so reported once, by the caller, which names the pattern.
    pub unreadable: Option<String>,
}

/// The pages of an item's page `page` of a file that pairs `generate` with `paginate`, the split of `items`, its
/// list: page 1 keeps its item, which each numbered page shares.
pub(crate) fn expand_item(
    page: &Page,
    items: Box<[Dynamic]>,
    spec: &Arc<PaginateSpec>,
    config: &Config,
) -> Numbered {
    let split = Split::of(items.len(), spec.size);
    let slug: Box<str> = page.slug.as_str().into();
    numbered_pages(
        page,
        spec,
        Splits {
            items,
            published: split,
            drafts: split,
        },
        config,
        |n| InstanceId::ItemPage(slug.clone(), n),
    )
}

/// Pages 2 onwards of `page`, in number order, at the addresses `spec` gives, with page 1's pager: each numbered page
/// is named by `instance` of its number in its errors.
fn numbered_pages(
    page: &Page,
    spec: &Arc<PaginateSpec>,
    split: Splits,
    config: &Config,
    instance: impl Fn(NonZeroU32) -> InstanceId,
) -> Numbered {
    let Splits {
        items,
        published,
        drafts,
    } = split;
    let mut errors = Vec::new();
    let mut unreadable = None;
    let pattern = spec.address.as_deref().map(Pattern::parse_paged);
    let written = spec.address.as_deref().unwrap_or_default();
    let stem = page.rel.file_stem().unwrap_or_default().to_string_lossy();
    let (_, filename) = page_stem(&stem);
    // Where page `number` is, or why `paginate.address` can't place it; `None` when that was reported at load: a
    // pattern that doesn't parse, or a page 1 URL that can't be followed.
    let address_of = |number: NonZeroU32| match &pattern {
        Some(Err(_)) => None,
        Some(Ok(pattern)) => {
            let facts = Facts {
                slug: &page.slug,
                filename,
                title: &page.front_matter.title,
                date: page.front_matter.date.as_deref(),
                rel_dir: page.rel.parent().unwrap_or(Path::new("")),
                categories: None,
                number: Some(number),
            };
            Some(pattern.expand(&facts))
        }
        None => default_url(&page.route.url, number, config.trailing_slash).map(Ok),
    };
    let mut urls = Vec::with_capacity(drafts.pages.get() as usize);
    urls.push(page.route.url.clone());
    let mut routes: Vec<(NonZeroU32, Route)> = Vec::new();
    // Only `:number` differs between the pages, and it always expands, so a pattern that fails on page 2 fails on
    // every page: it is one problem, and there are no numbered pages.
    let second = NonZeroU32::MIN.saturating_add(1);
    let expands = match (drafts.pages > NonZeroU32::MIN).then(|| address_of(second)) {
        Some(Some(Err(e))) => {
            unreadable = Some(e);
            false
        }
        _ => true,
    };
    for n in 2..=drafts.pages.get() {
        let number = NonZeroU32::new(n).unwrap_or(NonZeroU32::MIN);
        let Some(Ok(address)) = expands.then(|| address_of(number)).flatten() else {
            urls.push(String::new());
            continue;
        };
        // A file name is checked on each page, as each page's address is its own.
        let route = route_for_address(&address);
        match check_file_names(&route.file) {
            Ok(()) => {
                urls.push(route.url.clone());
                routes.push((number, route));
            }
            Err(e) => {
                urls.push(String::new());
                let message = match written {
                    "" => format!("page {n} at `{address}`: {e}"),
                    written => format!("`paginate.address` `{written}`: {e}"),
                };
                errors.push(Error {
                    instance: Some(Box::new(instance(number))),
                    ..Error::new(&page.source, ErrorKind::Paginate(message))
                });
            }
        }
    }

    let set = Arc::new(PagerSet {
        spec: Arc::clone(spec),
        items,
        urls: urls.into_boxed_slice(),
        published,
        drafts,
        draft_excluded: page.draft_excluded,
        own_item: Default::default(),
        urls_value: Default::default(),
    });
    let pages = routes
        .into_iter()
        .map(|(number, route)| {
            let redirects = spec
                .address
                .is_none()
                .then(|| numbered_redirects(page, number, config.trailing_slash))
                .flatten();
            numbered(page, &set, number, route, redirects)
        })
        .collect();
    let first = PagerRef {
        set,
        number: NonZeroU32::MIN,
    };
    Numbered {
        first,
        pages,
        errors,
        unreadable,
    }
}

/// Page `number`'s redirects under the default address: from each alias of page 1, and from its previous address, the
/// address page `number` had when the list was there, so a list that moved keeps every page's address. Each is the
/// page's own, so a page that only a build with drafts has takes its redirects with it. `None` without an alias or a
/// previous address that numbers: one ending in `.html`, like such a page 1, has no default address for its pages.
fn numbered_redirects(
    page: &Page,
    number: NonZeroU32,
    trailing_slash: bool,
) -> Option<Box<PageRedirects>> {
    let redirects = page.redirects.as_deref()?;
    // A redirect from page 1's own file in some spelling redirects nothing, as page 1 is warned of.
    let numbered = |from: &str| {
        (!same_file(&route_for_address(from).file, &page.route.file))
            .then(|| default_url(from, number, trailing_slash))
            .flatten()
            .map(String::into_boxed_str)
    };
    let aliases: Box<[Box<str>]> = redirects
        .aliases
        .iter()
        .filter_map(|alias| numbered(alias))
        .collect();
    let prev: Box<[Box<str>]> = redirects.prev.iter().filter_map(|p| numbered(p)).collect();
    (!aliases.is_empty() || !prev.is_empty()).then(|| {
        Box::new(PageRedirects {
            aliases,
            prev,
            prev_unknown: Box::default(),
        })
    })
}

/// Page `number` of `page`'s file, or of its item: a copy of `page` at `route`, sharing its parts and its item, with
/// `redirects` of its own. It shows the collections `page` is in without being an item of any, and a page past those a
/// build without drafts has is a draft.
fn numbered(
    page: &Page,
    set: &Arc<PagerSet>,
    number: NonZeroU32,
    route: Route,
    redirects: Option<Box<PageRedirects>>,
) -> Page {
    Page {
        kind: page.kind,
        from_static: page.from_static,
        source: page.source.clone(),
        front_matter: page.front_matter.clone(),
        body: Arc::clone(&page.body),
        body_line: page.body_line,
        rel: page.rel.clone(),
        sidecar: page.sidecar.clone(),
        scripts: Arc::clone(&page.scripts),
        route,
        slug: page.slug.clone(),
        // The file's 0.6 URL and its `prev_address` are page 1's.
        dated: false,
        redirects,
        front_matter_sources: Arc::clone(&page.front_matter_sources),
        draft_excluded: page.draft_excluded || number > set.published.pages,
        memberships: page.memberships.names_only(),
        rules: page.rules,
        pre_block: page.pre_block.clone(),
        modules: page.modules.clone(),
        // Only a file's own page is reused by a later load, which makes the numbered pages again.
        own_modules: None,
        // An item's numbered pages share its item, so `item` and `item_key` are in scope on each.
        instance: page.instance.clone(),
        generator: None,
        paginate: None,
        pager: Some(PagerRef {
            set: Arc::clone(set),
            number,
        }),
        terms: None,
    }
}

/// Where page `number` is when `paginate.address` doesn't say: under `page_one`, page 1's URL or one it had, in its
/// form. `None` for one ending in `.html`, which has no form to follow.
fn default_url(page_one: &str, number: NonZeroU32, trailing_slash: bool) -> Option<String> {
    if page_one == "/" {
        // The home page is at `/` whatever the setting, so the setting gives the form.
        return Some(if trailing_slash {
            format!("/page/{number}/")
        } else {
            format!("/page/{number}")
        });
    }
    if page_one.ends_with('/') {
        Some(format!("{page_one}page/{number}/"))
    } else if page_one.ends_with(".html") {
        None
    } else {
        Some(format!("{page_one}/page/{number}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(n: u32) -> NonZeroU32 {
        NonZeroU32::new(n).unwrap()
    }

    #[test]
    fn numbered_pages_follow_page_ones_form() {
        assert_eq!(default_url("/", n(2), true).unwrap(), "/page/2/");
        assert_eq!(default_url("/", n(2), false).unwrap(), "/page/2");
        assert_eq!(default_url("/blog/", n(3), false).unwrap(), "/blog/page/3/");
        assert_eq!(default_url("/blog", n(3), true).unwrap(), "/blog/page/3");
        assert_eq!(default_url("/list.html", n(2), true), None);
    }

    /// The list positions `window` gives, in order.
    fn positions(len: usize, own: Option<usize>, start: usize, size: usize) -> Vec<usize> {
        let (range, skip) = window(len, own, start, size);
        range.filter(|i| Some(*i) != skip).collect()
    }

    #[test]
    fn a_window_steps_around_the_files_own_item() {
        // Seven items, the file's own at 0, 1 or 3, or none: the others in pages of 2 from the second page's start.
        assert_eq!(positions(7, None, 2, 2), [2, 3]);
        assert_eq!(positions(7, Some(0), 2, 2), [3, 4]);
        assert_eq!(positions(7, Some(1), 2, 2), [3, 4]);
        assert_eq!(positions(7, Some(2), 2, 2), [3, 4]);
        assert_eq!(positions(7, Some(3), 2, 2), [2, 4]);
        assert_eq!(positions(7, Some(4), 2, 2), [2, 3]);
        assert_eq!(positions(7, Some(6), 2, 2), [2, 3]);
        // The window is clamped to the list, which can be shorter than the count at load.
        assert_eq!(positions(7, Some(0), 4, 2), [5, 6]);
        assert_eq!(positions(7, Some(0), 6, 2), Vec::<usize>::new());
        assert_eq!(positions(7, Some(6), 6, 2), Vec::<usize>::new());
        assert_eq!(positions(7, None, 6, 2), [6]);
        assert_eq!(positions(0, None, 0, 2), Vec::<usize>::new());
        // Matches filtering the file's item out and slicing, for every place of it and every page.
        for len in 0..6 {
            for own in std::iter::once(None).chain((0..len).map(Some)) {
                let rest: Vec<usize> = (0..len).filter(|i| Some(*i) != own).collect();
                for start in (0..len + 2).step_by(2) {
                    let want: Vec<usize> = rest.iter().copied().skip(start).take(2).collect();
                    assert_eq!(positions(len, own, start, 2), want, "{len} {own:?} {start}");
                }
            }
        }
    }

    /// Every page of a file lists every page's URL, so the list is made once for the file and each page's `pager`
    /// holds the same strings.
    #[test]
    fn each_page_shares_one_list_of_urls() {
        use assert_fs::prelude::*;
        let tmp = assert_fs::TempDir::new().unwrap();
        let list = "---\ntitle: L\npaginate:\n  from: data.nums.list\n  size: 1\n---\nlist\n";
        tmp.child("content/index.md").write_str(list).unwrap();
        tmp.child("data/nums.toml")
            .write_str("list = [1, 2, 3]\n")
            .unwrap();
        let site = crate::site::Site::load(tmp.path()).unwrap();
        let urls: Vec<Array> = site
            .pages
            .iter()
            .filter_map(|p| p.pager.as_ref())
            .map(|pager| {
                let value = pager.value("index.md", Lists::none(), false);
                value["urls"].clone().into_array().unwrap()
            })
            .collect();
        assert_eq!(urls.len(), 3);
        let first = |urls: &Array| urls[2].clone().into_immutable_string().unwrap();
        assert_eq!(first(&urls[0]), "/page/3/");
        assert!(first(&urls[0]).ptr_eq(&first(&urls[2])));
    }

    #[test]
    fn an_empty_list_fills_one_page() {
        assert_eq!(Split::of(0, n(10)).pages, n(1));
        assert_eq!(Split::of(10, n(10)).pages, n(1));
        assert_eq!(Split::of(11, n(10)).pages, n(2));
        assert_eq!(Split::of(25, n(10)).pages, n(3));
    }
}
