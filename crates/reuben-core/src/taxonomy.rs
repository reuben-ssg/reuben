//! Taxonomies: the terms each `[taxonomies.<name>]` front matter field gives the pages that carry it.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rhai::{Array, Dynamic, Map};
use serde_json::Value;

use crate::address::slugify;
use crate::config::{Config, dotted};
use crate::error::{Error, ErrorKind};
use crate::site::Page;

/// The longest slug a term can have, made or set in `slugs`: a term's slug becomes a segment of a term page's
/// address and of `:categories`, and so a file or folder name, which most systems keep to 255 bytes.
pub(crate) const MAX_SLUG: usize = 200;

/// The slug of the term `entry`, trimmed: its `slugs` entry when it has one, else the entry slugified as `:title`
/// is. `taxonomy` names the table to add a slug to in the error for an entry that slugifies to nothing.
pub(crate) fn slug_of(
    taxonomy: &str,
    entry: &str,
    slugs: &BTreeMap<String, String>,
) -> Result<String, String> {
    let entry = entry.trim();
    if let Some(slug) = slugs.get(entry) {
        return Ok(slug.clone());
    }
    if entry.is_empty() {
        return Err("a term can't be empty".to_string());
    }
    let table = || dotted(&["taxonomies", taxonomy, "slugs"]);
    let slug = slugify(entry);
    if slug.is_empty() {
        return Err(format!(
            "{} slugifies to nothing; give it a slug in `[{}]`",
            Value::from(entry),
            table()
        ));
    }
    if slug.len() > MAX_SLUG {
        return Err(format!(
            "{} makes a slug of {} bytes, over the {MAX_SLUG} a slug can be; give it a shorter one in `[{}]`",
            Value::from(entry),
            slug.len(),
            table()
        ));
    }
    Ok(slug)
}

/// An entry of a taxonomy field: its place from 1, and its text or what it is instead.
type FieldItem<'a> = (usize, Result<Cow<'a, str>, &'static str>);

/// Each entry a taxonomy field lists, with its place from 1, as its text, a number as its decimal text, or what it
/// is instead; or, for a field that isn't a list, why it lists none, a message that follows the field's name.
fn items(value: &Value) -> Result<Vec<FieldItem<'_>>, String> {
    let Value::Array(items) = value else {
        return Err(match value {
            // A lone term is clearly meant as a list of one, so the fix is the list.
            Value::String(_) | Value::Number(_) => format!(
                " must be a list, even of one term; write it as `{}`",
                Value::Array(vec![value.clone()])
            ),
            _ => format!(" must be a list of text or numbers, not {}", kind(value)),
        });
    };
    Ok(items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let entry = match item {
                Value::String(s) => Ok(Cow::Borrowed(s.as_str())),
                Value::Number(n) => Ok(Cow::Owned(number_text(n))),
                _ => Err(kind(item)),
            };
            (i + 1, entry)
        })
        .collect())
}

/// A number as a term: a whole number as its integer text, so `2.0` is `2` and `1e3` is `1000`, and any other as
/// the shortest text that reads back as it.
fn number_text(n: &serde_json::Number) -> String {
    match n.as_f64() {
        Some(f) if !n.is_i64() && !n.is_u64() && f.is_finite() && f.fract() == 0.0 => {
            // `+ 0.0` turns `-0` into `0`.
            format!("{:.0}", f + 0.0)
        }
        Some(f) if !n.is_i64() && !n.is_u64() => f.to_string(),
        _ => n.to_string(),
    }
}

fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "true or false",
        Value::Number(_) => "a number",
        Value::String(_) => "text",
        Value::Array(_) => "a list",
        Value::Object(_) => "a map",
    }
}

/// The slugs of a page's `categories`, as the declared `categories` taxonomy makes them, each once, in the page's
/// order, joined by `/`. A page with a bad entry carries no categories, so its path is empty; the gathering reports
/// the entry.
pub(crate) fn category_path(value: &Value, slugs: &BTreeMap<String, String>) -> String {
    let Ok(items) = items(value) else {
        return String::new();
    };
    let mut seen: Vec<String> = Vec::new();
    for (_, entry) in items {
        let Ok(slug) = entry.and_then(|e| slug_of("categories", &e, slugs).map_err(|_| "")) else {
            return String::new();
        };
        if !seen.contains(&slug) {
            seen.push(slug);
        }
    }
    seen.join("/")
}

/// Every declared taxonomy's terms, in name order, and the warnings about them, worked out once per load.
#[derive(Debug, Default)]
pub(crate) struct Taxonomies {
    /// By name.
    list: BTreeMap<String, Taxonomy>,
    warnings: Vec<Warning>,
}

#[derive(Debug)]
pub(crate) struct Taxonomy {
    /// In slug order.
    pub terms: Vec<Term>,
    /// Each page that carries terms, in page order, with its terms as indices into `terms`, in the order its field
    /// lists them, each once.
    pages: Vec<(usize, Box<[usize]>)>,
}

/// One slug within one taxonomy, from every page that lists it, drafts included, so its name is the same with and
/// without drafts.
#[derive(Debug)]
pub(crate) struct Term {
    pub slug: String,
    /// The spelling the most pages use, ties going to the first in code point order.
    pub name: String,
    /// Each spelling, in code point order.
    pub spellings: Vec<Spelling>,
    /// The pages that carry the term, in page order.
    pub carriers: Vec<Carrier>,
    /// The URL of the term's page, from the `generate` file over the taxonomy, in a build with drafts; `""` when no
    /// file makes one. Read through [`Term::url`], as a build without drafts may leave the page out.
    url: String,
    /// The term's page is a draft: its file is one, or every page that carries the term is.
    page_draft: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Spelling {
    pub text: String,
    /// Every page that writes it, in page order, as indices into the site's pages.
    pub pages: Vec<usize>,
    /// The pages it is the first spelling of the term on, which is what the name is chosen by.
    counted: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Carrier {
    /// The page's index in the site's pages.
    pub page: usize,
    /// The page is in only a build with drafts.
    pub draft: bool,
}

#[derive(Debug)]
struct Warning {
    text: String,
    /// Given in a build without drafts.
    plain: bool,
    /// Given in a build with drafts.
    drafts: bool,
}

#[cfg(test)]
pub(crate) static GATHERED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

impl Term {
    /// The URL of the term's page in a build with or without `drafts`: `""` when that build leaves the page out, or
    /// no file makes one.
    pub(crate) fn url(&self, drafts: bool) -> &str {
        if self.page_draft && !drafts {
            ""
        } else {
            &self.url
        }
    }

    /// The term as a page's `page.terms` lists it in a build with or without `drafts`.
    fn value(&self, drafts: bool) -> Dynamic {
        let mut map = Map::new();
        map.insert("name".into(), self.name.as_str().into());
        map.insert("slug".into(), self.slug.as_str().into());
        map.insert("url".into(), self.url(drafts).into());
        map.into()
    }

    /// Whether some page carries the term in a build with or without `drafts`.
    #[cfg(test)]
    pub(crate) fn in_build(&self, drafts: bool) -> bool {
        drafts || self.carriers.iter().any(|c| !c.draft)
    }
}

impl Taxonomies {
    /// Each taxonomy, by name, in name order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, &Taxonomy)> {
        self.list.iter().map(|(name, t)| (name.as_str(), t))
    }

    /// The warnings for a build with or without `drafts`, in a fixed order.
    pub(crate) fn warnings(&self, drafts: bool) -> impl Iterator<Item = &str> {
        self.warnings
            .iter()
            .filter(move |w| if drafts { w.drafts } else { w.plain })
            .map(|w| w.text.as_str())
    }

    /// The terms of the taxonomy `name`, drafts' included, or why there is no such taxonomy, a message on `from`.
    pub(crate) fn terms(&self, name: &str) -> Result<&[Term], String> {
        if let Some(taxonomy) = self.list.get(name) {
            return Ok(&taxonomy.terms);
        }
        let known: Vec<String> = self.list.keys().map(|k| format!("`{k}`")).collect();
        Err(match known.as_slice() {
            [] => format!("`from`: there is no taxonomy `{name}`; this site declares none"),
            [one] => format!("`from`: there is no taxonomy `{name}`; the one taxonomy is {one}"),
            [rest @ .., last] => format!(
                "`from`: there is no taxonomy `{name}`; the taxonomies are {} and {last}",
                rest.join(", ")
            ),
        })
    }

    /// Gives each term the URL of its page from the `generate` file over its taxonomy, among `pages`, the pages as
    /// expanded. Two files over one taxonomy are an error on each, naming the others, as a term would have two pages.
    pub(crate) fn link(&mut self, root: &Path, pages: &[Page]) -> Vec<Error> {
        let mut errors = Vec::new();
        if self.list.is_empty() {
            return errors;
        }
        let mut files: BTreeMap<&str, Vec<&Path>> = BTreeMap::new();
        for page in pages {
            if let Some(spec) = page.generator.as_deref()
                && let crate::frontmatter::Source::Taxonomy(name) = &spec.from
                && self.list.contains_key(&**name)
            {
                files.entry(name).or_default().push(&page.source);
            }
        }
        let shown = |path: &Path| {
            let path = path.strip_prefix(root).unwrap_or(path);
            path.to_string_lossy().replace('\\', "/")
        };
        for (name, files) in &mut files {
            files.sort();
            if files.len() > 1 {
                for file in files.iter() {
                    let others: Vec<String> = files
                        .iter()
                        .filter(|f| *f != file)
                        .map(|f| shown(f))
                        .collect();
                    let (last, rest) = others.split_last().expect("two files or more");
                    let (others, verb) = match rest {
                        [] => (last.clone(), "makes"),
                        rest => (format!("{} and {last}", rest.join(", ")), "make"),
                    };
                    errors.push(Error::new(
                        file,
                        ErrorKind::Generate(format!(
                            "{others} also {verb} a page for each `taxonomies.{name}` term, but a term has one page; \
                             keep one of the files"
                        )),
                    ));
                }
            }
            // Both files still make their pages, so each one's own errors are reported; the first by path gives the
            // URLs, so links to term pages keep resolving and add no errors of their own to a build that fails anyway.
            let first = files[0];
            let terms = &mut self
                .list
                .get_mut(*name)
                .expect("only declared taxonomies")
                .terms;
            for page in pages.iter().filter(|p| p.source == first) {
                let Some(crate::site::InstanceItem::Term { slug, .. }) =
                    page.instance.as_deref().map(|i| &i.item)
                else {
                    continue;
                };
                if let Ok(i) = terms.binary_search_by(|t| t.slug.as_str().cmp(slug)) {
                    terms[i].url = page.route.url.clone();
                    terms[i].page_draft = page.draft_excluded;
                }
            }
        }
        errors
    }

    /// Points each page index at the same page in `pages`, the pages as loaded with the pages their files make
    /// inserted after each file.
    pub(crate) fn reindex(&mut self, pages: &[Page]) {
        if self.list.is_empty() {
            return;
        }
        let own: Vec<usize> = (0..pages.len())
            .filter(|&i| !pages[i].is_derived())
            .collect();
        for term in self.list.values_mut().flat_map(|t| &mut t.terms) {
            for carrier in &mut term.carriers {
                carrier.page = own[carrier.page];
            }
            for page in term.spellings.iter_mut().flat_map(|s| &mut s.pages) {
                *page = own[*page];
            }
        }
        for (page, _) in self.list.values_mut().flat_map(|t| &mut t.pages) {
            *page = own[*page];
        }
    }

    /// Gives every page in `pages`, the pages as expanded, its `page.terms`: each declared taxonomy with the terms the
    /// page carries in it, `[]` where it carries none. Pages that carry nothing share one value.
    pub(crate) fn give_terms(&self, pages: &mut [Page]) {
        let none: Map = self
            .list
            .keys()
            .map(|name| (name.as_str().into(), Dynamic::from_array(Array::new())))
            .collect();
        // Each term as a page lists it without drafts, and with them when its URL differs there, as when its page is
        // a draft; made once and copied onto every page that carries it.
        let values: Vec<Vec<(Dynamic, Option<Dynamic>)>> = self
            .list
            .values()
            .map(|taxonomy| {
                taxonomy
                    .terms
                    .iter()
                    .map(|term| {
                        let with = (term.url(false) != term.url(true)).then(|| term.value(true));
                        (term.value(false), with)
                    })
                    .collect()
            })
            .collect();
        // What each term gives a page, and the declared taxonomies, printed, so a page a load takes from the last one
        // keeps its value while what it is made from is as it was.
        let text = |hasher: &mut xxhash_rust::xxh3::Xxh3Default, s: &str| {
            hasher.update(&(s.len() as u64).to_le_bytes());
            hasher.update(s.as_bytes());
        };
        let prints: Vec<Vec<u128>> = self
            .list
            .values()
            .map(|taxonomy| {
                taxonomy
                    .terms
                    .iter()
                    .map(|term| {
                        let mut hasher = xxhash_rust::xxh3::Xxh3Default::new();
                        for part in [&term.name, &term.slug, term.url(false), term.url(true)] {
                            text(&mut hasher, part);
                        }
                        hasher.digest128()
                    })
                    .collect()
            })
            .collect();
        let mut declared = xxhash_rust::xxh3::Xxh3Default::new();
        for name in self.list.keys() {
            text(&mut declared, name);
        }
        let declared = declared.digest128();
        // Each page's taxonomies, as indices into `values` with the page's terms of each.
        let mut carried: BTreeMap<usize, Vec<(usize, &[usize])>> = BTreeMap::new();
        for (at, taxonomy) in self.list.values().enumerate() {
            for (page, terms) in &taxonomy.pages {
                carried.entry(*page).or_default().push((at, terms));
            }
        }
        let names: Vec<&str> = self.list.keys().map(String::as_str).collect();
        let map_of = |lists: &[(usize, &[usize])], drafts: bool| {
            let mut map = none.clone();
            for &(at, terms) in lists {
                let list: Array = terms
                    .iter()
                    .map(|&t| match &values[at][t] {
                        (_, Some(with)) if drafts => with.clone(),
                        (without, _) => without.clone(),
                    })
                    .collect();
                map.insert(names[at].into(), list.into());
            }
            map
        };
        let shared = Arc::new(PageTerms::new(
            [none.clone(), Map::new()],
            false,
            Box::default(),
            declared,
        ));
        let print_of = |lists: &[(usize, &[usize])]| {
            let mut hasher = xxhash_rust::xxh3::Xxh3Default::new();
            hasher.update(&declared.to_le_bytes());
            for &(at, terms) in lists {
                hasher.update(&(at as u64).to_le_bytes());
                hasher.update(&(terms.len() as u64).to_le_bytes());
                for &t in terms {
                    hasher.update(&prints[at][t].to_le_bytes());
                }
            }
            hasher.digest128()
        };
        for (i, page) in pages.iter_mut().enumerate() {
            let Some(lists) = carried.get(&i) else {
                page.terms = Some(Arc::clone(&shared));
                continue;
            };
            // A page the load took from the last one has the value that load gave it.
            let print = print_of(lists);
            if page.terms.as_ref().is_some_and(|t| t.print == print) {
                continue;
            }
            let differ = lists
                .iter()
                .any(|&(at, terms)| terms.iter().any(|&t| values[at][t].1.is_some()));
            let maps = [
                map_of(lists, false),
                if differ {
                    map_of(lists, true)
                } else {
                    Map::new()
                },
            ];
            let carries = lists.iter().map(|&(at, _)| names[at].into()).collect();
            page.terms = Some(Arc::new(PageTerms::new(maps, differ, carries, print)));
        }
    }

    /// Whether each page of the load, by its index before any `generate` or `paginate` file made pages, carries a
    /// term of one of the taxonomies in `read`.
    /// Empty when no taxonomy is read, as on a site that declares none.
    pub(crate) fn carried_at_load(&self, read: &BTreeSet<String>, pages: usize) -> Vec<bool> {
        if read.is_empty() {
            return Vec::new();
        }
        let mut carried = vec![false; pages];
        for (_, taxonomy) in self.list.iter().filter(|(name, _)| read.contains(*name)) {
            for (page, _) in &taxonomy.pages {
                carried[*page] = true;
            }
        }
        carried
    }

    /// The print of everything [`Taxonomies::build`] reads to make the terms of the taxonomies in `read`, given
    /// `print`, the print of what each carrier's item is made from by source, `None` for a page with no item: each
    /// taxonomy's name and `sort`, and each term in the build with its name, slug, URL, and its carriers' sources and
    /// item prints in page order. Equal prints make equal terms as far as an item's print covers everything the item
    /// holds, as [`crate::collections::build_reusing`] trusts it to.
    pub(crate) fn print(
        &self,
        pages: &[Page],
        print: impl Fn(&Path) -> Option<u128>,
        read: &BTreeSet<String>,
        config: &Config,
        drafts: bool,
    ) -> u128 {
        let mut hasher = xxhash_rust::xxh3::Xxh3Default::new();
        let text = |hasher: &mut xxhash_rust::xxh3::Xxh3Default, s: &[u8]| {
            hasher.update(&(s.len() as u64).to_le_bytes());
            hasher.update(s);
        };
        hasher.update(&[u8::from(drafts)]);
        // Each taxonomy, term and carrier is marked by a 1 ahead of it, and each list ended by a 0.
        for (name, taxonomy) in self.list.iter().filter(|(name, _)| read.contains(*name)) {
            hasher.update(&[1]);
            text(&mut hasher, name.as_bytes());
            let sort = config
                .taxonomies
                .get(name)
                .and_then(|t| t.sort.as_deref())
                .unwrap_or_default();
            text(&mut hasher, sort.as_bytes());
            for term in &taxonomy.terms {
                let mut carriers = term
                    .carriers
                    .iter()
                    .filter(|c| drafts || !c.draft)
                    .peekable();
                if carriers.peek().is_none() {
                    continue;
                }
                hasher.update(&[1]);
                text(&mut hasher, term.name.as_bytes());
                text(&mut hasher, term.slug.as_bytes());
                text(&mut hasher, term.url(drafts).as_bytes());
                for carrier in carriers {
                    let source = pages[carrier.page].source.as_path();
                    hasher.update(&[1]);
                    text(&mut hasher, source.as_os_str().as_encoded_bytes());
                    match print(source) {
                        Some(print) => {
                            hasher.update(&[1]);
                            hasher.update(&print.to_le_bytes());
                        }
                        None => hasher.update(&[0]),
                    }
                }
                hasher.update(&[0]);
            }
            hasher.update(&[0]);
        }
        hasher.digest128()
    }

    /// The terms of each taxonomy in `read` as scripts see them in a build with or without `drafts`, by name: each
    /// term that some page in the build carries, in slug order, as `#{ name, slug, url, count, pages }`, where
    /// `pages` are the items `items` holds for those pages, among `pages`, the site's, in the taxonomy's `sort`
    /// order. Empty when no taxonomy is read.
    pub(crate) fn build(
        &self,
        pages: &[Page],
        item: impl FnMut(&Page) -> Option<Map>,
        read: &BTreeSet<String>,
        config: &Config,
        drafts: bool,
    ) -> Map {
        self.build_sharing(pages, item, read, config, drafts).0
    }

    /// [`Taxonomies::build`], with the array of every carrier's item once that the terms list, and each item's
    /// position in it by source.
    pub(crate) fn build_sharing<'p>(
        &self,
        pages: &'p [Page],
        mut item: impl FnMut(&Page) -> Option<Map>,
        read: &BTreeSet<String>,
        config: &Config,
        drafts: bool,
    ) -> (Map, Arc<Array>, HashMap<&'p Path, u32>) {
        let mut out = Map::new();
        // Every carrier's item once, which every term it carries lists by its position here.
        let mut shared = Array::new();
        // By source, as items are: the pages of a paginated file share one.
        let mut position: HashMap<&Path, Option<u32>> = HashMap::new();
        for (_, taxonomy) in self.list.iter().filter(|(name, _)| read.contains(*name)) {
            for term in &taxonomy.terms {
                for carrier in term.carriers.iter().filter(|c| drafts || !c.draft) {
                    let source = pages[carrier.page].source.as_path();
                    position.entry(source).or_insert_with(|| {
                        shared.push(Dynamic::from_map(item(&pages[carrier.page])?));
                        u32::try_from(shared.len() - 1).ok()
                    });
                }
            }
        }
        let shared = Arc::new(shared);
        for (name, taxonomy) in self.list.iter().filter(|(name, _)| read.contains(*name)) {
            let sort = config
                .taxonomies
                .get(name)
                .and_then(|t| t.sort.as_deref())
                .unwrap_or_default();
            let terms: Array = taxonomy
                .terms
                .iter()
                .filter_map(|term| {
                    let carriers: Vec<&Carrier> = term
                        .carriers
                        .iter()
                        .filter(|c| drafts || !c.draft)
                        .collect();
                    if carriers.is_empty() {
                        return None;
                    }
                    // A page whose item can't be made is reported on its own account, which fails the build, so a
                    // build that writes pages lists every page `count` counts.
                    let mut listed: Vec<u32> = carriers
                        .iter()
                        .filter_map(|c| {
                            position
                                .get(pages[c.page].source.as_path())
                                .copied()
                                .flatten()
                        })
                        .collect();
                    crate::script::collection::sort_at(&shared, &mut listed, sort);
                    let mut map = Map::new();
                    map.insert("name".into(), term.name.as_str().into());
                    map.insert("slug".into(), term.slug.as_str().into());
                    map.insert("url".into(), term.url(drafts).into());
                    map.insert(
                        "count".into(),
                        Dynamic::from_int(crate::paginate::int(carriers.len())),
                    );
                    // A collection, as `collections.<name>` is, so copying a term copies a pointer to its pages,
                    // not the pages: every thread's `taxonomies` and every term page's `item` share them, and every
                    // term shares each item.
                    let pages = crate::script::collection::Collection::of(shared.clone(), listed);
                    map.insert("pages".into(), Dynamic::from(pages));
                    Some(Dynamic::from_map(map))
                })
                .collect();
            out.insert(name.as_str().into(), terms.into());
        }
        let at = position
            .into_iter()
            .filter_map(|(source, at)| Some((source, at?)))
            .collect();
        (out, shared, at)
    }
}

/// The term of `taxonomy` whose slug is `slug` in `built`, the terms [`Taxonomies::build`] made, as a term page's
/// `item`.
pub(crate) fn term_in(built: &Map, taxonomy: &str, slug: &str) -> Option<Dynamic> {
    let terms = built.get(taxonomy)?.read_lock::<Array>()?;
    let slug_of = |term: &Dynamic| {
        term.read_lock::<Map>()
            .and_then(|m| m.get("slug")?.clone().into_immutable_string().ok())
            .unwrap_or_default()
    };
    // Terms are in slug order, by bytes.
    let at = terms
        .binary_search_by(|term| slug_of(term).as_bytes().cmp(slug.as_bytes()))
        .ok()?;
    Some(terms[at].clone())
}

/// A page's `page.terms` in a build without drafts and in one with them, which differ only in the URLs of term pages
/// that only a build with drafts has, each with its hash, for the incremental build to tell when it changed.
#[derive(Debug)]
pub(crate) struct PageTerms {
    /// The value without drafts, and with them when that differs.
    values: (Dynamic, Option<Dynamic>),
    hashes: [u64; 2],
    /// The taxonomies the page carries terms of, by name.
    carries: Box<[Box<str>]>,
    /// The print of what the value is made from: the declared taxonomies, and the name, slug and URLs of each term
    /// the page carries, in the order its fields list them.
    print: u128,
}

impl PageTerms {
    /// `maps` without and with drafts, which `differ` says aren't the same; the second is read only when they aren't.
    fn new(maps: [Map; 2], differ: bool, carries: Box<[Box<str>]>, print: u128) -> Self {
        let [plain, drafts] = maps;
        let values = (
            Dynamic::from_map(plain),
            differ.then(|| Dynamic::from_map(drafts)),
        );
        // Maps, lists and text, which always hash.
        let hash = |v: &Dynamic| crate::incremental::changes::value_hash(v).unwrap_or_default();
        let first = hash(&values.0);
        let hashes = [first, values.1.as_ref().map_or(first, hash)];
        Self {
            values,
            hashes,
            carries,
            print,
        }
    }

    /// Whether the page carries a term of one of the taxonomies `names`.
    pub(crate) fn carries_any(&self, names: &BTreeSet<String>) -> bool {
        self.carries.iter().any(|name| names.contains(&**name))
    }

    /// The value in a build with or without `drafts`.
    pub(crate) fn value(&self, drafts: bool) -> &Dynamic {
        match &self.values {
            (_, Some(with)) if drafts => with,
            (without, _) => without,
        }
    }

    /// The hash of [`PageTerms::value`].
    pub(crate) fn hash(&self, drafts: bool) -> u64 {
        self.hashes[usize::from(drafts)]
    }
}

/// A taxonomy field of a page that failed to load or of a `_dir.toml`, checked as a loaded page's is, though it gives
/// no page terms.
#[derive(Debug)]
pub(crate) struct FailedField {
    pub name: String,
    pub value: Value,
    /// The page, or the `_dir.toml` that sets the field.
    pub set_by: PathBuf,
    /// A page has the field, so a `slugs` entry it writes counts as used. A `_dir.toml`'s own field, checked on it
    /// directly, is no page's and is checked for errors alone.
    pub page: bool,
}

/// Each problem with a taxonomy field, reported on the file that sets it, each once however many pages inherit it.
struct Problems<'a> {
    errors: Vec<Error>,
    reported: HashSet<(&'a Path, String)>,
}

impl<'a> Problems<'a> {
    fn fail(&mut self, set_by: &'a Path, message: String) {
        if !self.reported.contains(&(set_by, message.clone())) {
            self.errors
                .push(Error::new(set_by, ErrorKind::Taxonomy(message.clone())));
            self.reported.insert((set_by, message));
        }
    }
}

/// The terms the field `name` gives a page, each as (slug, spelling) in the field's order, or `None` when an entry
/// is bad, which gives the page none; every problem is reported, so each shows in one run. Each `slugs` entry the
/// field writes is added to `mapped`, a bad field's too, so it isn't also called unused.
fn check_field<'v>(
    name: &str,
    slugs: &'v BTreeMap<String, String>,
    value: &'v Value,
    set_by: &'v Path,
    problems: &mut Problems<'v>,
    mapped: &mut BTreeSet<&'v str>,
) -> Option<Vec<(String, String)>> {
    let mut map = |entry: &str| {
        if let Some((key, _)) = slugs.get_key_value(entry.trim()) {
            mapped.insert(key.as_str());
        }
    };
    let items = match items(value) {
        Ok(items) => items,
        Err(problem) => {
            match value {
                Value::String(s) => map(s),
                Value::Number(n) => map(&number_text(n)),
                _ => {}
            }
            problems.fail(set_by, format!("`{name}`{problem}"));
            return None;
        }
    };
    let mut clean = true;
    let mut carried = Vec::with_capacity(items.len());
    for (at, entry) in &items {
        let problem = match entry {
            Err(kind) => format!(": entry {at} is {kind}, not text or a number"),
            Ok(entry) => {
                let entry = entry.trim();
                map(entry);
                if entry.is_empty() {
                    format!(": entry {at} is empty")
                } else {
                    match slug_of(name, entry, slugs) {
                        Ok(slug) => {
                            carried.push((slug, entry.to_string()));
                            continue;
                        }
                        Err(problem) => format!(": {problem}"),
                    }
                }
            }
        };
        clean = false;
        problems.fail(set_by, format!("`{name}`{problem}"));
    }
    clean.then_some(carried)
}

/// What a page carries in each taxonomy: the pages that can join a collection, which are those in a folder of
/// `content/`. Any other file that sets a taxonomy field itself carries none, with a warning. Every bad field and
/// entry, on any page, loaded or in `failed`, is an error on the file that sets it, and gives the page no terms of
/// that taxonomy.
pub(crate) fn gather(
    root: &Path,
    pages: &[Page],
    failed: &[FailedField],
    config: &Config,
) -> (Taxonomies, Vec<Error>) {
    #[cfg(test)]
    GATHERED.lock().unwrap().push(root.to_path_buf());
    let shown = |path: &Path| {
        let path = path.strip_prefix(root).unwrap_or(path);
        path.to_string_lossy().replace('\\', "/")
    };
    let mut problems = Problems {
        errors: Vec::new(),
        reported: HashSet::new(),
    };
    let mut warnings = Warnings::default();
    let mut list = BTreeMap::new();
    for (name, taxonomy) in &config.taxonomies {
        let mut terms: BTreeMap<String, Gathered> = BTreeMap::new();
        let mut mapped: BTreeSet<&str> = BTreeSet::new();
        let mut carriers: Vec<(usize, Vec<String>)> = Vec::new();
        for (i, page) in pages.iter().enumerate() {
            let Some(value) = page.front_matter.extra.get(name) else {
                continue;
            };
            let set_by = set_by(page, name);
            let carries = crate::collections::joins_collection(page)
                && crate::collections::collection_of(&page.rel).is_some();
            // Only a field the page sets itself: one a `_dir.toml` sets is meant for the pages under it that carry.
            if !carries && set_by == page.source {
                let why = if page.generator.is_some() {
                    "gives no terms, as the pages a `generate` file makes carry none"
                } else if crate::collections::joins_collection(page) {
                    "gives this page no terms, as a page directly under content/ is in no collection"
                } else {
                    "gives this page no terms, as only Markdown pages and `.html` templates in a folder of content/ \
                     carry terms"
                };
                warnings.push(
                    format!("{}: `{name}` {why}", shown(set_by)),
                    page.draft_excluded,
                );
            }
            // Checked on every page, whether it carries terms or not, so `:categories` never drops an entry unseen.
            let checked = check_field(
                name,
                &taxonomy.slugs,
                value,
                set_by,
                &mut problems,
                &mut mapped,
            );
            let (Some(carried), true) = (checked, carries) else {
                continue;
            };
            let draft = page.draft_excluded;
            let mut counted: Vec<&str> = Vec::new();
            for (slug, spelling) in &carried {
                let first = !counted.contains(&slug.as_str());
                let term = terms.entry(slug.clone()).or_default();
                let written = term.spellings.entry(spelling.clone()).or_default();
                if written.pages.last() != Some(&i) {
                    written.pages.push(i);
                }
                // A page counts toward the name once, with its first spelling of the term.
                if first {
                    counted.push(slug);
                    written.counted += 1;
                    term.carriers.push(Carrier { page: i, draft });
                }
            }
            if !counted.is_empty() {
                carriers.push((i, counted.into_iter().map(str::to_string).collect()));
            }
        }
        for field in failed.iter().filter(|f| f.name == *name) {
            let mut unused = BTreeSet::new();
            check_field(
                name,
                &taxonomy.slugs,
                &field.value,
                &field.set_by,
                &mut problems,
                if field.page { &mut mapped } else { &mut unused },
            );
        }
        let terms: Vec<Term> = terms
            .into_iter()
            .map(|(slug, gathered)| gathered.into_term(slug))
            .collect();
        // Given in a build only when that build's pages write the term two ways, listing only those pages, so a
        // merge only drafts cause warns only with drafts.
        for term in terms.iter().filter(|t| t.spellings.len() > 1) {
            let plain = merge_warning(name, term, pages, false, &shown);
            let drafts = merge_warning(name, term, pages, true, &shown);
            match (plain, drafts) {
                (Some(plain), Some(drafts)) if plain == drafts => warnings.push(plain, false),
                (plain, drafts) => {
                    warnings.add(plain, true, false);
                    warnings.add(drafts, false, true);
                }
            }
        }
        for term in taxonomy.slugs.keys() {
            if !mapped.contains(term.as_str()) {
                let parts = ["taxonomies", name, "slugs", term];
                let file = config.blame(root, &parts.join("."));
                warnings.push(
                    format!(
                        "{}: `{}` maps a term no page uses",
                        shown(&file),
                        config.shown(&parts)
                    ),
                    false,
                );
            }
        }
        let index = |slug: &str| {
            terms
                .binary_search_by(|t| t.slug.as_str().cmp(slug))
                .expect("every carried slug is a term")
        };
        let pages = carriers
            .into_iter()
            .map(|(page, slugs)| (page, slugs.iter().map(|s| index(s)).collect()))
            .collect();
        list.insert(name.clone(), Taxonomy { terms, pages });
    }
    let taxonomies = Taxonomies {
        list,
        warnings: warnings.list,
    };
    (taxonomies, problems.errors)
}

/// A term as gathered: its spellings, each with its pages, and its carriers.
#[derive(Default)]
struct Gathered {
    spellings: BTreeMap<String, Spelling>,
    carriers: Vec<Carrier>,
}

impl Gathered {
    fn into_term(self, slug: String) -> Term {
        let spellings: Vec<Spelling> = self
            .spellings
            .into_iter()
            .map(|(text, spelling)| Spelling { text, ..spelling })
            .collect();
        // In code point order already, so the first of the most counted wins a tie.
        let mut name = &spellings[0];
        for spelling in &spellings[1..] {
            if spelling.counted > name.counted {
                name = spelling;
            }
        }
        Term {
            slug,
            name: name.text.clone(),
            carriers: self.carriers,
            spellings,
            url: String::new(),
            page_draft: false,
        }
    }
}

/// The warning for a term a build with or without `drafts` writes more than one way, listing each spelling with its
/// pages in that build, drafts marked; `None` when that build writes it one way.
fn merge_warning(
    taxonomy: &str,
    term: &Term,
    pages: &[Page],
    drafts: bool,
    shown: &dyn Fn(&Path) -> String,
) -> Option<String> {
    let built = |i: &&usize| drafts || !pages[**i].draft_excluded;
    let spellings: Vec<&Spelling> = term
        .spellings
        .iter()
        .filter(|s| s.pages.iter().any(|i| built(&i)))
        .collect();
    if spellings.len() < 2 {
        return None;
    }
    // The name is chosen counting drafts, so a build without them may not write it.
    let from = match spellings.iter().any(|s| s.text == term.name) {
        true => "",
        false => ", the spelling of a draft this build leaves out",
    };
    let written: Vec<String> = spellings
        .iter()
        .map(|spelling| {
            let mut on: Vec<String> = spelling
                .pages
                .iter()
                .filter(built)
                .map(|&i| {
                    let page = &pages[i];
                    let draft = if page.draft_excluded { " (draft)" } else { "" };
                    format!("{}{draft}", shown(&page.source))
                })
                .collect();
            on.sort();
            format!(
                "{} ({})",
                Value::from(spelling.text.as_str()),
                on.join(", ")
            )
        })
        .collect();
    let (last, rest) = written
        .split_last()
        .expect("a merged term has two spellings");
    Some(format!(
        "{taxonomy} term {} is written {} ways: {} and {last}; they are one term, named {}{from}; to keep them apart, \
         give one a slug of its own in `[{}]`",
        Value::from(term.slug.as_str()),
        written.len(),
        rest.join(", "),
        Value::from(term.name.as_str()),
        dotted(&["taxonomies", taxonomy, "slugs"]),
    ))
}

/// Warnings in the order they were found, each given once, and only with drafts when only drafts gave it.
#[derive(Default)]
struct Warnings {
    list: Vec<Warning>,
    at: HashMap<String, usize>,
}

impl Warnings {
    /// A warning for every build, or, when `drafts_only`, only a build with drafts.
    fn push(&mut self, text: String, drafts_only: bool) {
        self.add(Some(text), !drafts_only, true);
    }

    /// A warning for the builds `plain` and `drafts` say, if any.
    fn add(&mut self, text: Option<String>, plain: bool, drafts: bool) {
        let Some(text) = text else {
            return;
        };
        match self.at.get(&text) {
            Some(&i) => {
                self.list[i].plain |= plain;
                self.list[i].drafts |= drafts;
            }
            None => {
                self.at.insert(text.clone(), self.list.len());
                self.list.push(Warning {
                    text,
                    plain,
                    drafts,
                });
            }
        }
    }
}

/// The file that sets the page's field `name`: the page, or the `_dir.toml` it inherits it from.
fn set_by<'a>(page: &'a Page, name: &str) -> &'a Path {
    source_of(&page.front_matter_sources, name).unwrap_or(&page.source)
}

/// The file `sources` says set the field `name`, if any.
pub(crate) fn source_of<'a>(
    sources: &'a BTreeMap<String, PathBuf>,
    name: &str,
) -> Option<&'a Path> {
    // A map has a source for each of its keys rather than one for itself.
    let nested = format!("{name}.");
    sources
        .get(name)
        .or_else(|| {
            sources
                .iter()
                .find_map(|(k, file)| k.starts_with(&nested).then_some(file))
        })
        .map(PathBuf::as_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::site::Site;
    use assert_fs::TempDir;
    use assert_fs::prelude::*;

    fn slugs(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn a_slug_is_the_slugs_entry_or_the_entry_slugified() {
        let none = BTreeMap::new();
        let cpp = slugs(&[("C++", "cpp")]);
        assert_eq!(
            slug_of("tags", "Sour Things", &none).unwrap(),
            "sour-things"
        );
        assert_eq!(slug_of("tags", "C++", &cpp).unwrap(), "cpp");
        assert_eq!(slug_of("tags", " C++ ", &cpp).unwrap(), "cpp");
        assert_eq!(slug_of("tags", "C++", &none).unwrap(), "c");
        assert_eq!(slug_of("tags", "C#", &none).unwrap(), "c");
        assert_eq!(slug_of("tags", " Go ", &none).unwrap(), "go");
        assert_eq!(slug_of("tags", "3", &none).unwrap(), "3");
        assert_eq!(slug_of("tags", "1.5", &none).unwrap(), "1-5");
        assert_eq!(
            slug_of("tags", "日本語", &slugs(&[("日本語", "ja")])).unwrap(),
            "ja"
        );
        for entry in ["🦀", "日本語"] {
            let e = slug_of("tags", entry, &none).unwrap_err();
            assert!(
                e.contains(entry) && e.contains("`[taxonomies.tags.slugs]`"),
                "{e}"
            );
        }
        assert!(slug_of("tags", "  ", &none).is_err());
    }

    fn site_of(files: &[(&str, &str)]) -> TempDir {
        let tmp = TempDir::new().unwrap();
        for (path, text) in files {
            tmp.child(path).write_str(text).unwrap();
        }
        tmp
    }

    /// The same site as `tagged()` in `tests/taxonomies.rs`.
    fn tagged() -> TempDir {
        site_of(&[
            (
                "reuben.toml",
                "title = \"T\"\n[taxonomies.tags]\n[taxonomies.tags.slugs]\n\"C++\" = \"cpp\"\n[taxonomies.categories]\nsort = \"-date\"\n",
            ),
            (
                "content/index.md",
                "---\ntitle: Home\ntags: [Web]\n---\nhome\n",
            ),
            (
                "content/about.md",
                "---\ntitle: About\ntags: [Web]\n---\nabout\n",
            ),
            (
                "content/blog/a.md",
                "---\ntitle: A\ndate: 2026-01-01\ntags: [Rust, Web, rust]\ncategories: [Sour Things]\n---\na\n",
            ),
            (
                "content/blog/b.md",
                "---\ntitle: B\ndate: 2026-02-01\ntags: [rust, \"C++\"]\n---\nb\n",
            ),
            (
                "content/blog/c.md",
                "---\ntitle: C\ndate: 2026-03-01\ndraft: true\ntags: [Rust, \" Go \"]\n---\nc\n",
            ),
            ("content/guide/_dir.toml", "tags = [\"guide\"]\n"),
            ("content/guide/one.md", "---\ntitle: One\n---\none\n"),
        ])
    }

    fn load(tmp: &TempDir) -> Site {
        Site::load(tmp.path()).unwrap_or_else(|e| panic!("{e:#?}"))
    }

    /// Each term of `taxonomy` in the build `drafts` says, as (slug, name, its carriers' paths under content/).
    fn terms(site: &Site, taxonomy: &str, drafts: bool) -> Vec<(String, String, Vec<String>)> {
        let taxonomy = site
            .taxonomies
            .list
            .get(taxonomy)
            .unwrap_or_else(|| panic!("no {taxonomy}"));
        taxonomy
            .terms
            .iter()
            .filter(|t| t.in_build(drafts))
            .map(|t| {
                let pages = t
                    .carriers
                    .iter()
                    .filter(|c| drafts || !c.draft)
                    .map(|c| site.pages[c.page].rel.to_string_lossy().replace('\\', "/"))
                    .collect();
                (t.slug.clone(), t.name.clone(), pages)
            })
            .collect()
    }

    fn slugs_of(terms: &[(String, String, Vec<String>)]) -> Vec<&str> {
        terms.iter().map(|t| t.0.as_str()).collect()
    }

    #[test]
    fn terms_come_in_slug_order_named_by_the_most_pages() {
        let site = load(&tagged());
        let published = terms(&site, "tags", false);
        assert_eq!(slugs_of(&published), ["cpp", "guide", "rust", "web"]);
        let all = terms(&site, "tags", true);
        assert_eq!(slugs_of(&all), ["cpp", "go", "guide", "rust", "web"]);
        let find = |terms: &[(String, String, Vec<String>)], slug: &str| {
            terms.iter().find(|t| t.0 == slug).unwrap().clone()
        };
        // `a.md` writes both spellings but counts once, for the first; the draft `c.md` counts toward the name in
        // every build.
        assert_eq!(
            find(&published, "rust"),
            (
                "rust".into(),
                "Rust".into(),
                vec!["blog/a.md".into(), "blog/b.md".into()]
            )
        );
        assert_eq!(
            find(&all, "rust").2,
            ["blog/a.md", "blog/b.md", "blog/c.md"]
        );
        assert_eq!(find(&published, "cpp").1, "C++");
        assert_eq!(find(&all, "go").1, "Go");
        // The root pages carry none.
        assert_eq!(find(&all, "web").2, ["blog/a.md"]);
        assert_eq!(find(&published, "guide").2, ["guide/one.md"]);
        assert_eq!(
            terms(&site, "categories", false),
            [(
                "sour-things".to_string(),
                "Sour Things".to_string(),
                vec!["blog/a.md".to_string()]
            )]
        );
    }

    #[test]
    fn a_tie_goes_to_the_first_spelling_in_code_point_order() {
        // Every way of giving three spellings to three files, under four sets of names, so the order the pages are
        // read in never picks the name.
        let spellings = ["go", "Go", "GO"];
        let orders = [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ];
        let names = [
            ["a", "b", "c"],
            ["z", "y", "x"],
            ["m", "a", "z"],
            ["q1", "q0", "q2"],
        ];
        for order in orders {
            for files in names {
                let pages: Vec<(String, String)> = files
                    .iter()
                    .zip(order)
                    .map(|(file, s)| {
                        (
                            format!("content/blog/{file}.md"),
                            format!("---\ntitle: T\ntags: [{}]\n---\nx\n", spellings[s]),
                        )
                    })
                    .collect();
                let mut files: Vec<(&str, &str)> = vec![("reuben.toml", "[taxonomies.tags]\n")];
                files.extend(pages.iter().map(|(p, t)| (p.as_str(), t.as_str())));
                let site = load(&site_of(&files));
                let terms = terms(&site, "tags", false);
                assert_eq!(terms.len(), 1);
                assert_eq!(terms[0].1, "GO", "{order:?} {files:?}");
            }
        }
    }

    #[test]
    fn a_number_is_its_shortest_text_and_a_whole_one_its_integer() {
        let site = load(&site_of(&[
            ("reuben.toml", "[taxonomies.tags]\n"),
            (
                "content/blog/a.md",
                "---\ntitle: A\ntags: [2.0, 1e3, 1.5, 0.1, 7]\n---\na\n",
            ),
        ]));
        let names: Vec<String> = terms(&site, "tags", false)
            .into_iter()
            .map(|t| t.1)
            .collect();
        assert_eq!(names, ["0.1", "1.5", "1000", "2", "7"]);
    }

    #[test]
    fn a_page_that_lists_a_term_twice_counts_once() {
        let site = load(&site_of(&[
            ("reuben.toml", "[taxonomies.tags]\n"),
            (
                "content/blog/a.md",
                "---\ntitle: A\ntags: [go, go, go]\n---\na\n",
            ),
            ("content/blog/b.md", "---\ntitle: B\ntags: [Go]\n---\nb\n"),
            ("content/blog/c.md", "---\ntitle: C\ntags: [Go]\n---\nc\n"),
        ]));
        let terms = terms(&site, "tags", false);
        assert_eq!(terms[0].1, "Go");
        assert_eq!(terms[0].2, ["blog/a.md", "blog/b.md", "blog/c.md"]);
    }

    #[test]
    fn pages_that_can_join_a_collection_carry_terms() {
        let fm = |rest: &str| format!("---\ntitle: T\ntags: [x]\n{rest}---\nbody\n");
        let site = load(&site_of(&[
            (
                "reuben.toml",
                "[taxonomies.tags]\n[collections.blog]\nexclude = [\"blog/out\"]\nwhere = \"page.title != \\\"T\\\"\"\n",
            ),
            ("content/blog/feed.html", &fm("")),
            ("content/blog/feed.xml", &fm("")),
            ("content/blog/out/a.md", &fm("")),
            ("content/blog/index.md", &fm("")),
            ("content/feed.html", &fm("")),
            (
                "content/people/team.md",
                &fm("generate: {from: data.team, address: /t/:slug/}\n"),
            ),
            (
                "content/list/index.md",
                &fm("paginate: {from: collections.blog, size: 1}\n"),
            ),
            ("data/team.toml", "[alice]\nname = \"Alice\"\n"),
            ("static/s.html", &fm("")),
        ]));
        let terms = terms(&site, "tags", false);
        assert_eq!(
            terms[0].2,
            [
                "blog/feed.html",
                "blog/index.md",
                "blog/out/a.md",
                "list/index.md"
            ],
            "{terms:?}"
        );
    }

    #[test]
    fn a_page_with_a_bad_entry_carries_no_terms_of_its_taxonomy_and_keeps_the_others() {
        let tmp = site_of(&[
            (
                "reuben.toml",
                "[taxonomies.tags]\n[taxonomies.categories]\n",
            ),
            (
                "content/blog/a.md",
                "---\ntitle: A\ntags: [ok, [x]]\ncategories: [Kept]\n---\na\n",
            ),
            (
                "content/blog/b.md",
                "---\ntitle: B\ntags: [ok, \"🦀\"]\n---\nb\n",
            ),
        ]);
        let site = Site::load(tmp.path()).unwrap();
        assert_eq!(site.load_errors.len(), 2, "{:#?}", site.load_errors);
        // A bad entry of any kind leaves the page with none of the taxonomy's terms.
        assert!(terms(&site, "tags", true).is_empty());
        assert_eq!(terms(&site, "categories", false)[0].2, ["blog/a.md"]);
    }

    #[test]
    fn carriers_follow_their_pages_past_the_pages_generate_files_make() {
        let site = load(&site_of(&[
            ("reuben.toml", "[taxonomies.tags]\n"),
            (
                "content/a/team.md",
                "---\ntitle: T\ngenerate: {from: data.team, address: /t/:slug/}\n---\nx\n",
            ),
            ("content/b/x.md", "---\ntitle: X\ntags: [x]\n---\nx\n"),
            (
                "data/team.toml",
                "[alice]\nname = \"Alice\"\n[bob]\nname = \"Bob\"\n",
            ),
        ]));
        assert_eq!(terms(&site, "tags", false)[0].2, ["b/x.md"]);
    }

    /// Each term of `taxonomy` with its `url` in a build with or without `drafts`, as (slug, url).
    fn urls(site: &Site, taxonomy: &str, drafts: bool) -> Vec<(String, String)> {
        site.taxonomies.list[taxonomy]
            .terms
            .iter()
            .map(|t| (t.slug.clone(), t.url(drafts).to_string()))
            .collect()
    }

    fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    const TERM_FILE: (&str, &str) = (
        "content/tags/term.md",
        "---\ntitle: Tag\ngenerate: {from: taxonomies.tags, address: /tags/:slug/, title: name}\n---\nterm\n",
    );

    #[test]
    fn a_terms_url_is_its_page_from_the_generate_file_over_its_taxonomy() {
        let tmp = tagged();
        tmp.child(TERM_FILE.0).write_str(TERM_FILE.1).unwrap();
        let site = load(&tmp);
        let all = [
            ("cpp", "/tags/cpp/"),
            ("go", "/tags/go/"),
            ("guide", "/tags/guide/"),
            ("rust", "/tags/rust/"),
            ("web", "/tags/web/"),
        ];
        assert_eq!(urls(&site, "tags", true), pairs(&all));
        // `go`'s page is a draft, built only with drafts, so a build without them has no URL for it.
        let mut published = all;
        published[1].1 = "";
        assert_eq!(urls(&site, "tags", false), pairs(&published));
        // No file makes `categories` pages.
        for drafts in [false, true] {
            assert_eq!(
                urls(&site, "categories", drafts),
                pairs(&[("sour-things", "")])
            );
        }
    }

    #[test]
    fn a_draft_term_file_gives_urls_only_with_drafts() {
        let tmp = tagged();
        tmp.child(TERM_FILE.0)
            .write_str(
                &TERM_FILE
                    .1
                    .replace("title: Tag\n", "title: Tag\ndraft: true\n"),
            )
            .unwrap();
        let site = load(&tmp);
        let slugs = ["cpp", "go", "guide", "rust", "web"];
        let none: Vec<(&str, &str)> = slugs.iter().map(|s| (*s, "")).collect();
        assert_eq!(urls(&site, "tags", false), pairs(&none));
        let all: Vec<String> = slugs.iter().map(|s| format!("/tags/{s}/")).collect();
        let all: Vec<(&str, &str)> = slugs
            .iter()
            .zip(&all)
            .map(|(s, u)| (*s, u.as_str()))
            .collect();
        assert_eq!(urls(&site, "tags", true), pairs(&all));
    }

    #[test]
    fn a_paginated_index_of_terms_gives_them_no_url() {
        let tmp = tagged();
        tmp.child("content/tags/all.md")
            .write_str("---\ntitle: All\npaginate: {from: taxonomies.tags, size: 2}\n---\nall\n")
            .unwrap();
        let site = load(&tmp);
        for drafts in [false, true] {
            assert!(
                urls(&site, "tags", drafts)
                    .iter()
                    .all(|(_, url)| url.is_empty())
            );
        }
    }

    #[test]
    fn with_two_generate_files_over_a_taxonomy_the_first_by_path_gives_the_urls() {
        let tmp = tagged();
        tmp.child(TERM_FILE.0).write_str(TERM_FILE.1).unwrap();
        tmp.child("content/a/term.md")
            .write_str("---\ntitle: Tag\ngenerate: {from: taxonomies.tags, address: /a/:slug/}\n---\nterm\n")
            .unwrap();
        let site = Site::load(tmp.path()).unwrap();
        assert_eq!(site.load_errors.len(), 2, "{:#?}", site.load_errors);
        for drafts in [false, true] {
            assert_eq!(
                urls(&site, "tags", drafts)[0],
                ("cpp".into(), "/a/cpp/".into())
            );
        }
    }

    #[test]
    fn a_site_with_no_taxonomies_never_gathers() {
        let tmp = site_of(&[("content/blog/a.md", "---\ntitle: A\ntags: [x]\n---\na\n")]);
        load(&tmp);
        let gathered = |dir: &Path| {
            GATHERED
                .lock()
                .unwrap()
                .iter()
                .filter(|p| p.starts_with(dir))
                .count()
        };
        assert_eq!(gathered(tmp.path()), 0);
        tmp.child("reuben.toml")
            .write_str("[taxonomies.tags]\n")
            .unwrap();
        load(&tmp);
        assert_eq!(gathered(tmp.path()), 1);
    }
}
