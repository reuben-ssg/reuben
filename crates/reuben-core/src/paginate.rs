//! The numbered pages of a `paginate` file: its own page is page 1, and each further page is a copy of it at its own
//! address, sharing the file's parts.

use std::num::NonZeroU32;
use std::path::Path;
use std::sync::Arc;

use rhai::Dynamic;

use crate::address::{Facts, Pattern, date_prefix};
use crate::collections::Defs;
use crate::config::Config;
use crate::data::SiteData;
use crate::error::{Error, ErrorKind};
use crate::frontmatter::{PaginateSpec, Source};
use crate::generate::{Item, collection, with_list};
use crate::route::{Route, route_for_address};
use crate::site::{InstanceId, Page, PagerRef, check_file_names};

/// What every page of one paginated file shares: its list and how it splits, in a build with drafts and one without.
// Most of it is for the pages' `pager` value as they render, which nothing reads yet.
#[allow(dead_code)]
#[derive(Debug)]
pub(crate) struct PagerSet {
    pub spec: Arc<PaginateSpec>,
    /// A data source's items, each as `generate` would give `item`; empty for a collection, whose items are built
    /// with the collections at render.
    pub items: Box<[Dynamic]>,
    /// Every page's URL, page 1's first, as a build with drafts has them; a build without drafts has the first
    /// `published.pages`.
    pub urls: Box<[String]>,
    /// The split in a build without drafts.
    pub published: Split,
    /// The split in a build with drafts, which has at least as many items and pages.
    pub drafts: Split,
    /// Whether the file itself is hidden from builds without drafts, which its numbered pages may be as well only
    /// because a draft member gives them items.
    pub draft_excluded: bool,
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
        })
    }
}

/// How many items a list has and how many pages they fill.
#[allow(dead_code)]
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

/// Page 1's pager, and pages 2 onwards of `page`, in number order, with every problem with the source or an
/// address. `pages` are the site's loaded pages, which a collection source takes its members from, drafts included,
/// and `page` itself left out: a list never lists itself. `None` when `page` isn't paginated.
pub(crate) fn expand(
    page: &Page,
    data: &SiteData,
    pages: &[Page],
    defs: &Defs,
    config: &Config,
) -> Option<(PagerRef, Vec<Page>, Vec<Error>)> {
    let spec = page.paginate.as_ref()?;
    let mut errors = Vec::new();
    let fail = |number: Option<NonZeroU32>, message: String| Error {
        instance: number
            .filter(|n| n.get() > 1)
            .map(|n| Box::new(InstanceId::Page(n))),
        ..Error::new(&page.source, ErrorKind::Paginate(message))
    };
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
                        Item::Member(_) => None,
                    })
                    .collect();
            });
            if let Err(message) = found {
                errors.push(fail(None, message));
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
                errors.push(fail(None, message));
                (Box::default(), 0, 0)
            }
        },
    };
    let published = Split::of(published, spec.size);
    let drafts = Split::of(all, spec.size);

    let pattern = spec.address.as_deref().map(Pattern::parse_paged);
    let filename = file_name(&page.rel);
    let mut urls = Vec::with_capacity(drafts.pages.get() as usize);
    urls.push(page.route.url.clone());
    let mut routes: Vec<(NonZeroU32, Route)> = Vec::new();
    for n in 2..=drafts.pages.get() {
        let number = NonZeroU32::new(n).unwrap_or(NonZeroU32::MIN);
        let address = match &pattern {
            // The table was checked at load, and a pattern that doesn't parse is reported there.
            Some(Err(_)) => None,
            Some(Ok(pattern)) => {
                let facts = Facts {
                    slug: &page.slug,
                    filename: &filename,
                    title: &page.front_matter.title,
                    date: page.front_matter.date.as_deref(),
                    rel_dir: page.rel.parent().unwrap_or(Path::new("")),
                    categories: None,
                    number: Some(number),
                };
                let written = spec.address.as_deref().unwrap_or_default();
                match pattern.expand(&facts) {
                    Ok(address) => Some(Ok((address, written))),
                    Err(e) => Some(Err(format!("`paginate.address` `{written}`: {e}"))),
                }
            }
            // A page 1 URL that can't be followed is reported at load.
            None => default_url(&page.route.url, number, config.trailing_slash)
                .map(|address| Ok((address, ""))),
        };
        let route = address.map(|found| {
            found.and_then(|(address, written)| {
                let route = route_for_address(&address);
                check_file_names(&route.file)
                    .map(|()| route)
                    .map_err(|e| match written {
                        "" => format!("page {n} at `{address}`: {e}"),
                        written => format!("`paginate.address` `{written}`: {e}"),
                    })
            })
        });
        match route {
            Some(Ok(route)) => {
                urls.push(route.url.clone());
                routes.push((number, route));
            }
            Some(Err(message)) => {
                urls.push(String::new());
                errors.push(fail(Some(number), message));
            }
            None => urls.push(String::new()),
        }
    }

    let set = Arc::new(PagerSet {
        spec: Arc::clone(spec),
        items,
        urls: urls.into_boxed_slice(),
        published,
        drafts,
        draft_excluded: page.draft_excluded,
    });
    let made = routes
        .into_iter()
        .map(|(number, route)| numbered(page, &set, number, route))
        .collect();
    let first = PagerRef {
        set,
        number: NonZeroU32::MIN,
    };
    Some((first, made, errors))
}

/// Page `number` of `page`'s file: a copy of `page` at `route`, sharing its parts. It shows the collections `page`
/// is in without being an item of any, and a page past those a build without drafts has is a draft.
fn numbered(page: &Page, set: &Arc<PagerSet>, number: NonZeroU32, route: Route) -> Page {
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
        // The file's 0.6 URL and its redirects are page 1's.
        dated: false,
        redirects: None,
        front_matter_sources: Arc::clone(&page.front_matter_sources),
        draft_excluded: page.draft_excluded || number > set.published.pages,
        memberships: page.memberships.names_only(),
        rules: page.rules,
        pre_block: page.pre_block.clone(),
        modules: page.modules.clone(),
        // Only a file's own page is reused by a later load, which makes the numbered pages again.
        own_modules: None,
        instance: None,
        generator: None,
        paginate: None,
        pager: Some(PagerRef {
            set: Arc::clone(set),
            number,
        }),
    }
}

/// Where page `number` is when `paginate.address` doesn't say: under page 1's URL, in its form. `None` for a page 1
/// URL ending in `.html`, which has no form to follow.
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

/// What `:filename` gives for the page at `rel`: its file name without the extension or a date prefix.
fn file_name(rel: &Path) -> String {
    let stem = rel
        .file_stem()
        .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
    if stem == "index" {
        return stem;
    }
    match date_prefix(&stem) {
        Some((_, rest)) => rest.to_string(),
        None => stem,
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

    #[test]
    fn an_empty_list_fills_one_page() {
        assert_eq!(Split::of(0, n(10)).pages, n(1));
        assert_eq!(Split::of(10, n(10)).pages, n(1));
        assert_eq!(Split::of(11, n(10)).pages, n(2));
        assert_eq!(Split::of(25, n(10)).pages, n(3));
    }

    #[test]
    fn filename_drops_the_extension_and_a_date_prefix() {
        assert_eq!(file_name(Path::new("blog/2024-01-02-list.md")), "list");
        assert_eq!(file_name(Path::new("blog/index.md")), "index");
        assert_eq!(file_name(Path::new("archive.md")), "archive");
    }
}
