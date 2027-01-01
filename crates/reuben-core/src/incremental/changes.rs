//! What changed between two loads of a site: files, `data` keys, collection items and membership.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rhai::{Dynamic, Map};
use serde::{Deserialize, Serialize};
use xxhash_rust::xxh3::Xxh3Default;

use crate::page;
use crate::paginate;
use crate::script::collection::Collection;
use crate::site::{InstanceItem, Page, PageKey, PageKeyRef, PagerRef, Site};

use super::snapshot::Snapshot;

/// A file as it was last seen: missing, or its size, modification time and content hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Print {
    Missing,
    File {
        len: u64,
        modified: Option<SystemTime>,
        hash: u64,
        /// Modified no earlier than the print was taken, or than the render that read it began: the file may have
        /// changed unseen, so the next look counts it as changed.
        racy: bool,
    },
}

/// What [`Prints::look`] saw of a file: whether it changed, and the print to keep in place of the old one, if any.
#[derive(Debug)]
pub(crate) struct Look {
    pub(crate) changed: bool,
    print: Option<Print>,
}

impl Look {
    /// Whether there is a print to keep.
    pub(crate) fn keeps(&self) -> bool {
        self.print.is_some()
    }
}

/// Every file the graph depends on, as last seen. Size and modification time are compared first, as Git's index and
/// Cargo do, and the content is hashed only when they differ, when the print is racy, or when the watcher reported
/// the path. A file rewritten with the same size and modified time, outside the racy window, is seen as unchanged
/// until something else changes it, as in `git`.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Prints {
    files: HashMap<PathBuf, Print>,
}

impl Prints {
    /// Whether `path` differs from its print, updating the print. A path never seen before, or whose print was
    /// racy, counts as changed. `reported` forces a content comparison.
    #[cfg(test)]
    pub fn changed(&mut self, path: &Path, reported: bool) -> bool {
        let look = self.look(path, reported);
        let changed = look.changed;
        self.apply(path, look);
        changed
    }

    /// Looks at `path` as [`Prints::changed`] does, changing nothing, so many files can be looked at in parallel and
    /// what was seen kept with [`Prints::apply`] only once it is acted on.
    pub(crate) fn look(&self, path: &Path, reported: bool) -> Look {
        let meta = fs::metadata(path).ok().filter(fs::Metadata::is_file);
        let fresh = || match meta {
            None => Print::Missing,
            Some(_) => print_of(path, SystemTime::now()),
        };
        let Some(old) = self.files.get(path) else {
            return Look {
                changed: true,
                print: Some(fresh()),
            };
        };
        // The common case, a file whose size and time are as printed, keeps its print as it is.
        if let (
            Print::File {
                len,
                modified,
                racy: false,
                ..
            },
            Some(meta),
        ) = (old, &meta)
            && !reported
            && *len == meta.len()
            && *modified == meta.modified().ok()
        {
            return Look {
                changed: false,
                print: None,
            };
        }
        let new = fresh();
        let changed = match (old, &new) {
            (Print::File { racy: true, .. }, _) => true,
            (Print::Missing, Print::Missing) => false,
            (Print::File { hash: a, .. }, Print::File { hash: b, .. }) => a != b,
            _ => true,
        };
        Look {
            changed,
            print: Some(new),
        }
    }

    /// Keeps what [`Prints::look`] saw of `path`.
    pub(crate) fn apply(&mut self, path: &Path, look: Look) {
        if let Some(print) = look.print {
            match self.files.get_mut(path) {
                Some(old) => *old = print,
                None => {
                    self.files.insert(path.to_path_buf(), print);
                }
            }
        }
    }

    /// Prints `path` as it is after a render that started at `since` and read it. A file modified since then may
    /// have been read before or after the edit, so its print is racy and it counts as changed next time.
    pub fn take(&mut self, path: &Path, since: SystemTime) {
        self.files.insert(path.to_path_buf(), print_of(path, since));
    }

    /// Copies `from`'s print of `path` here. Whether `from` had one.
    pub(crate) fn carry(&mut self, from: &Prints, path: &Path) -> bool {
        match from.files.get(path) {
            Some(print) => {
                self.files.insert(path.to_path_buf(), print.clone());
                true
            }
            None => false,
        }
    }

    /// Whether `path` has a print.
    #[cfg(test)]
    pub fn knows(&self, path: &Path) -> bool {
        self.files.contains_key(path)
    }

    /// Forgets every print not in `keep`.
    pub fn retain(&mut self, keep: &HashSet<&Path>) {
        self.files.retain(|p, _| keep.contains(p.as_path()));
    }
}

/// `path` hashed now; racy when it may have been modified after `since`.
fn print_of(path: &Path, since: SystemTime) -> Print {
    let Some(meta) = fs::metadata(path).ok().filter(fs::Metadata::is_file) else {
        return Print::Missing;
    };
    match hash_file(path) {
        Ok(hash) => {
            let modified = meta.modified().ok();
            Print::File {
                len: meta.len(),
                modified,
                hash,
                racy: racy(modified, since, SystemTime::now()),
            }
        }
        Err(_) => Print::Missing,
    }
}

/// Whether a file last modified at `modified` may have changed after `since`. A file's time can trail the write by
/// up to [`slack`], so a time that far before `since` still counts. A time in the future says nothing about `since`
/// (the file came from an archive, or a server whose clock runs ahead), and treating it as racy would make every
/// page that uses it render on every rebuild.
pub(crate) fn racy(modified: Option<SystemTime>, since: SystemTime, now: SystemTime) -> bool {
    let Some(m) = modified else {
        return true;
    };
    m + slack(m) >= since && m <= now + WHOLE_SECONDS
}

/// How far a file system's times can trail a write: [`WHOLE_SECONDS`] where it keeps whole seconds (FAT keeps even
/// ones), or the tick of the coarse clock that finer file systems take their times from (a jiffy, at most 10 ms, on
/// Linux, and about 16 ms on Windows). `serve` waits longer than that after a save before it rebuilds, so an edit
/// isn't racy there unless its file system keeps whole seconds.
fn slack(modified: SystemTime) -> Duration {
    let whole = modified
        .duration_since(UNIX_EPOCH)
        .is_ok_and(|d| d.subsec_nanos() == 0);
    if whole {
        WHOLE_SECONDS
    } else {
        Duration::from_millis(20)
    }
}

const WHOLE_SECONDS: Duration = Duration::from_secs(2);

fn hash_file(path: &Path) -> io::Result<u64> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Xxh3Default::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(hasher.digest());
        }
        hasher.update(&buf[..n]);
    }
}

/// Whether two script values are the same. A type this doesn't know counts as different, so a change is never
/// missed. Snapshots keep [`value_hash`] instead, so this is what the hash is tested against.
#[cfg(test)]
pub fn same(a: &Dynamic, b: &Dynamic) -> bool {
    if a.is_unit() || b.is_unit() {
        return a.is_unit() && b.is_unit();
    }
    if let (Ok(x), Ok(y)) = (a.as_bool(), b.as_bool()) {
        return x == y;
    }
    if let (Ok(x), Ok(y)) = (a.as_int(), b.as_int()) {
        return x == y;
    }
    if let (Ok(x), Ok(y)) = (a.as_float(), b.as_float()) {
        return x.to_bits() == y.to_bits();
    }
    if let (Ok(x), Ok(y)) = (a.as_char(), b.as_char()) {
        return x == y;
    }
    if a.is_string() && b.is_string() {
        let (x, y) = (
            a.read_lock::<rhai::ImmutableString>(),
            b.read_lock::<rhai::ImmutableString>(),
        );
        return matches!((x, y), (Some(x), Some(y)) if *x == *y);
    }
    if a.is_array() && b.is_array() {
        let (Some(x), Some(y)) = (a.read_lock::<rhai::Array>(), b.read_lock::<rhai::Array>())
        else {
            return false;
        };
        return x.len() == y.len() && x.iter().zip(y.iter()).all(|(x, y)| same(x, y));
    }
    if a.is_map() && b.is_map() {
        let (Some(x), Some(y)) = (a.read_lock::<Map>(), b.read_lock::<Map>()) else {
            return false;
        };
        return same_map(&x, &y);
    }
    if let (Some(x), Some(y)) = (a.read_lock::<Collection>(), b.read_lock::<Collection>()) {
        return x.len() == y.len()
            && x.iter().zip(y.iter()).all(|(x, y)| same(x, y))
            && same_map(x.tree(), y.tree());
    }
    false
}

#[cfg(test)]
fn same_map(a: &Map, b: &Map) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|((ka, va), (kb, vb))| ka == kb && same(va, vb))
}

/// A hash of a script value that agrees with [`same`]: `None` where `same` doesn't know the type, and otherwise equal
/// for values `same` calls the same. Each value carries a type tag, so `1` and `1.0` and `"1"` differ.
pub fn value_hash(v: &Dynamic) -> Option<u64> {
    let mut hasher = Xxh3Default::new();
    feed(v, &mut hasher).then(|| hasher.digest())
}

/// Adds `v` to `hasher`; false when `v` holds a type [`same`] doesn't know.
fn feed(v: &Dynamic, hasher: &mut Xxh3Default) -> bool {
    if v.is_unit() {
        hasher.update(&[0]);
    } else if let Ok(x) = v.as_bool() {
        hasher.update(&[1, u8::from(x)]);
    } else if let Ok(x) = v.as_int() {
        hasher.update(&[2]);
        hasher.update(&x.to_le_bytes());
    } else if let Ok(x) = v.as_float() {
        hasher.update(&[3]);
        hasher.update(&x.to_bits().to_le_bytes());
    } else if let Ok(x) = v.as_char() {
        hasher.update(&[4]);
        hasher.update(&u32::from(x).to_le_bytes());
    } else if let Some(s) = v
        .is_string()
        .then(|| v.read_lock::<rhai::ImmutableString>())
        .flatten()
    {
        feed_str(&s, hasher);
    } else if let Some(items) = v.is_array().then(|| v.read_lock::<rhai::Array>()).flatten() {
        hasher.update(&[6]);
        hasher.update(&(items.len() as u64).to_le_bytes());
        return items.iter().all(|item| feed(item, hasher));
    } else if let Some(map) = v.is_map().then(|| v.read_lock::<Map>()).flatten() {
        hasher.update(&[7]);
        hasher.update(&(map.len() as u64).to_le_bytes());
        for (key, value) in map.iter() {
            feed_str(key, hasher);
            if !feed(value, hasher) {
                return false;
            }
        }
    } else if let Some(collection) = v.read_lock::<Collection>() {
        // A term's pages, its items and its tree.
        hasher.update(&[8]);
        hasher.update(&(collection.len() as u64).to_le_bytes());
        if !collection.iter().all(|item| feed(item, hasher)) {
            return false;
        }
        let tree = collection.tree();
        hasher.update(&(tree.len() as u64).to_le_bytes());
        for (key, value) in tree.iter() {
            feed_str(key, hasher);
            if !feed(value, hasher) {
                return false;
            }
        }
    } else {
        return false;
    }
    true
}

/// A string, length first so that neighbours in an array or map can't blur into each other.
fn feed_str(s: &str, hasher: &mut Xxh3Default) {
    hasher.update(&[5]);
    hasher.update(&(s.len() as u64).to_le_bytes());
    hasher.update(s.as_bytes());
}

/// Whether two value hashes, as kept in a snapshot, say the value changed. A value of an unknown type always has.
pub(crate) fn hash_changed(a: Option<u64>, b: Option<u64>) -> bool {
    !matches!((a, b), (Some(x), Some(y)) if x == y)
}

/// The top-level `data` keys whose values differ between the last load's hashes and a new load.
pub fn changed_data_keys(old: &BTreeMap<String, Option<u64>>, new: &Map) -> BTreeSet<String> {
    let keys: BTreeSet<&str> = old
        .keys()
        .map(String::as_str)
        .chain(new.keys().map(|k| k.as_str()))
        .collect();
    keys.into_iter()
        .filter(|k| match (old.get(*k), new.get(*k)) {
            (Some(a), Some(b)) => hash_changed(*a, value_hash(b)),
            _ => true,
        })
        .map(str::to_string)
        .collect()
}

/// How the collections changed between two loads.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ItemChanges {
    /// A page joined or left a collection, or a collection's order may have changed.
    pub membership: bool,
    /// The fields whose value changed, or that appeared or disappeared, in any item.
    pub fields: BTreeSet<String>,
    /// Some item gained or lost a field.
    pub presence: bool,
}

/// The hash of each field of the collection item `page` has in `site`, or `None` when it isn't a member of the
/// build.
pub(crate) fn item_hashes(
    site: &Site,
    page: &Page,
    drafts: bool,
) -> Option<BTreeMap<String, Option<u64>>> {
    if !site.items_read.reads_member(page) {
        return None;
    }
    item_fields(site, page, drafts)
}

/// The [`item_hash`] of the item `page` has in `site` as a page that carries a term whose pages are read, or `None`
/// when it carries none, isn't in the build, or its item can't be made or hashed.
pub(crate) fn carried_hash(site: &Site, page: &Page, drafts: bool) -> Option<u64> {
    if !site.items_read.carried(page) {
        return None;
    }
    item_fields(site, page, drafts).as_ref().and_then(item_hash)
}

/// The hash of each field of `page`'s item, whatever reads it, or `None` when it isn't in the build or its item
/// can't be made.
pub(crate) fn item_fields(
    site: &Site,
    page: &Page,
    drafts: bool,
) -> Option<BTreeMap<String, Option<u64>>> {
    if !(drafts || !page.draft_excluded) {
        return None;
    }
    let pre = site.pre_block(page);
    let mut map = page::page_map(page, &site.config, &pre.toc, drafts).ok()?;
    map.insert("summary".into(), pre.summary.clone().into());
    Some(
        map.iter()
            .map(|(k, v)| (k.to_string(), value_hash(v)))
            .collect(),
    )
}

/// One hash of a collection item's field hashes, as [`item_hashes`] gives them; `None` when a field can't be hashed.
pub(crate) fn item_hash(fields: &BTreeMap<String, Option<u64>>) -> Option<u64> {
    let mut hasher = Xxh3Default::new();
    for (name, hash) in fields {
        feed_str(name, &mut hasher);
        hasher.update(&(*hash)?.to_le_bytes());
    }
    Some(hasher.digest())
}

/// The hash of everything a generated page takes from its item rather than from its file: the item, which also gives
/// its slug, title, date and address, the name of its folder's collection, and its `item_key` when `item_key` is
/// read, since an insert before an array item shifts its key but not its value. `member` gives a collection member's
/// [`item_hash`] by source, and `term` a term's hash by taxonomy and slug, as [`TermHashes::term`] gives it. `None`
/// for a page with no item, or one whose item can't be hashed, which counts as changed every time.
pub(crate) fn instance_hash(
    page: &Page,
    item_key: bool,
    drafts: bool,
    member: impl FnOnce(&Path) -> Option<u64>,
    term: impl FnOnce(&str, &str) -> Option<u64>,
) -> Option<u64> {
    let instance = page.instance.as_deref()?;
    let item = match &instance.item {
        InstanceItem::Data(value) => value_hash(value)?,
        InstanceItem::Member(source) => member(source)?,
        // A term page's `item` is its term, and it takes its slug and, through `generate.title` and `generate.date`,
        // its title and date from the term too; the rest is its file's.
        InstanceItem::Term { taxonomy, slug } => {
            let mut hasher = Xxh3Default::new();
            feed_str(taxonomy, &mut hasher);
            feed_str(slug, &mut hasher);
            hasher.update(&term(taxonomy, slug)?.to_le_bytes());
            feed_str(&page.front_matter.title, &mut hasher);
            feed_str(
                page.front_matter.date.as_deref().unwrap_or_default(),
                &mut hasher,
            );
            hasher.update(&[u8::from(page.front_matter.date.is_some())]);
            hasher.digest()
        }
    };
    let mut hasher = Xxh3Default::new();
    hasher.update(&item.to_le_bytes());
    feed_str(instance.collection(drafts), &mut hasher);
    if item_key {
        hasher.update(&value_hash(&instance.key)?.to_le_bytes());
    }
    Some(hasher.digest())
}

/// The hash of each term of each taxonomy whose terms are read, as scripts see it in one build, and of each such
/// taxonomy's whole list, for telling which term pages, and which pages that read `taxonomies` or list a taxonomy's
/// terms, can see a change.
#[derive(Debug, Default)]
pub(crate) struct TermHashes {
    /// By taxonomy and slug, the terms some page in the build carries.
    terms: BTreeMap<String, BTreeMap<String, Option<u64>>>,
    /// By taxonomy, one hash of its terms in order.
    pub taxonomies: BTreeMap<String, Option<u64>>,
    /// By source, the [`carried_hash`] of each page whose item was made afresh to work these out, for the snapshot
    /// to take rather than make the item again.
    pub fresh: HashMap<PathBuf, Option<u64>>,
}

impl TermHashes {
    /// The terms of every taxonomy `site` reads the terms of, in a build with or without `drafts`. `item` gives the
    /// [`carried_hash`] of a page that carries a term, by its index in `site`'s pages and the page.
    ///
    /// A term is what [`crate::taxonomy::Taxonomies::build`] makes of it, a page's `item` or one of the terms in
    /// `taxonomies`: its name, slug, URL and count, and the items of the pages in the build that carry it. Its
    /// `pages` are those items in the taxonomy's `sort` order, which a page's item decides alone, the page's
    /// `path` breaking ties; so hashing them in page order tells every change to that list, a change of order
    /// included, apart from a change to the `sort` itself, which is in the config and renders every page.
    pub(crate) fn of(
        site: &Site,
        drafts: bool,
        item: impl Fn(usize, &Page) -> Option<u64>,
    ) -> Self {
        let mut out = Self::default();
        // By page index, each carrier's hash, asked for once however many terms it carries.
        let mut hashes: Vec<Option<Option<u64>>> = vec![None; site.pages.len()];
        let mut item = |at: usize| *hashes[at].get_or_insert_with(|| item(at, &site.pages[at]));
        for (name, taxonomy) in site
            .taxonomies
            .iter()
            .filter(|(name, _)| site.items_read.taxonomies.contains(*name))
        {
            let mut whole = Xxh3Default::new();
            let mut hashed = true;
            let mut terms = BTreeMap::new();
            for term in &taxonomy.terms {
                let carriers: Vec<usize> = term
                    .carriers
                    .iter()
                    .filter(|c| drafts || !c.draft)
                    .map(|c| c.page)
                    .collect();
                if carriers.is_empty() {
                    continue;
                }
                let hash = (|| {
                    let mut hasher = Xxh3Default::new();
                    feed_str(&term.name, &mut hasher);
                    feed_str(&term.slug, &mut hasher);
                    feed_str(term.url(drafts), &mut hasher);
                    hasher.update(&(carriers.len() as u64).to_le_bytes());
                    for at in carriers {
                        let source = site.pages[at].source.as_os_str().as_encoded_bytes();
                        hasher.update(&(source.len() as u64).to_le_bytes());
                        hasher.update(source);
                        hasher.update(&item(at)?.to_le_bytes());
                    }
                    Some(hasher.digest())
                })();
                feed_str(&term.slug, &mut whole);
                match hash {
                    Some(hash) => whole.update(&hash.to_le_bytes()),
                    None => hashed = false,
                }
                terms.insert(term.slug.clone(), hash);
            }
            out.taxonomies
                .insert(name.to_string(), hashed.then(|| whole.digest()));
            out.terms.insert(name.to_string(), terms);
        }
        out
    }

    /// The hash of the term of `taxonomy` whose slug is `slug`, `None` when no page in the build carries it or it
    /// can't be hashed.
    pub(crate) fn term(&self, taxonomy: &str, slug: &str) -> Option<u64> {
        *self.terms.get(taxonomy)?.get(slug)?
    }

    /// Whether the list of `taxonomy`'s terms may differ from the one `prev` hashed.
    pub(crate) fn changed(&self, prev: &BTreeMap<String, Option<u64>>, taxonomy: &str) -> bool {
        hash_changed(
            prev.get(taxonomy).copied().flatten(),
            self.taxonomies.get(taxonomy).copied().flatten(),
        )
    }

    /// Whether any taxonomy's list of terms may differ from the ones `prev` hashed.
    pub(crate) fn any_changed(&self, prev: &BTreeMap<String, Option<u64>>) -> bool {
        prev.len() != self.taxonomies.len()
            || self.taxonomies.keys().any(|name| self.changed(prev, name))
    }
}

/// What the `pager` of one of a paginated file's pages held as it rendered, for telling whether it would hold the same
/// now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PagerHash {
    /// The hash of every field but `total`: the page's items in order, its number, the page count and size, and
    /// every page's URL. `None` when an item can't be hashed, which counts as changed every time.
    rest: Option<u64>,
    /// `pager.total`, apart, as an item that comes or goes changes it on every page while most pages show none of it.
    total: rhai::INT,
}

impl PagerHash {
    /// The hash of what `pager` gives one of a paginated file's pages as `pager` in a build with or without `drafts`,
    /// the same as hashing that value field by field, but from the items where they are rather than a copy of them.
    /// `path` and `lists` are as [`PagerRef::value`] takes them.
    pub(crate) fn of_pager(
        pager: &PagerRef,
        path: &str,
        lists: crate::page::Lists<'_>,
        drafts: bool,
    ) -> Self {
        let fields = pager.fields(drafts);
        let mut hasher = Xxh3Default::new();
        let int = |name: &str, n: usize, hasher: &mut Xxh3Default| {
            feed_str(name, hasher);
            hasher.update(&[2]);
            hasher.update(&paginate::int(n).to_le_bytes());
        };
        let url = |name: &str, n: usize, hasher: &mut Xxh3Default| {
            feed_str(name, hasher);
            feed_str(fields.url(n), hasher);
        };
        // The value's fields in its map's order, `total` left out.
        int("count", fields.count, &mut hasher);
        url("first", 1, &mut hasher);
        feed_str("items", &mut hasher);
        let hashed = pager.with_items(path, lists, drafts, |len, items| {
            hasher.update(&[6]);
            hasher.update(&(len as u64).to_le_bytes());
            for item in items {
                if !feed(item, &mut hasher) {
                    return false;
                }
            }
            true
        });
        if hashed {
            url("last", fields.count, &mut hasher);
            url("next", fields.number + 1, &mut hasher);
            int("number", fields.number, &mut hasher);
            url("prev", fields.number - 1, &mut hasher);
            int("size", fields.size, &mut hasher);
            feed_str("urls", &mut hasher);
            hasher.update(&[6]);
            hasher.update(&(fields.urls.len() as u64).to_le_bytes());
            for url in fields.urls {
                feed_str(url, &mut hasher);
            }
        }
        Self {
            rest: hashed.then(|| hasher.digest()),
            total: paginate::int(fields.total),
        }
    }

    /// The hash of `pager`, the `pager` value of one of a paginated file's pages, which [`PagerHash::of_pager`] must
    /// agree with.
    #[cfg(test)]
    pub(crate) fn of(pager: &Map) -> Self {
        let mut hasher = Xxh3Default::new();
        let mut hashed = true;
        let mut total = 0;
        for (name, value) in pager.iter() {
            if name.as_str() == "total" {
                total = value.as_int().unwrap_or_default();
                continue;
            }
            feed_str(name, &mut hasher);
            hashed &= feed(value, &mut hasher);
            if !hashed {
                break;
            }
        }
        Self {
            rest: hashed.then(|| hasher.digest()),
            total,
        }
    }

    /// Whether a page whose `pager` hashed to `prev` when it rendered would see another `pager` now, as `now`; a
    /// change to the total counts only when `total` says the page may read it. A page with no hash, or one that
    /// can't be hashed, would.
    pub(crate) fn changed(prev: Option<Self>, now: Option<Self>, total: bool) -> bool {
        match (prev, now) {
            (Some(prev), Some(now)) => {
                hash_changed(prev.rest, now.rest) || (total && prev.total != now.total)
            }
            _ => true,
        }
    }
}

/// Compares the items of the pages in `candidates` (pages whose own files changed, that appeared or that disappeared)
/// between the `old` snapshot and the `new` load. Every other page's item is the same in both, since an item comes
/// only from the page's own files, the config and the collection definitions, and a change to either of those
/// re-renders everything anyway.
pub fn item_changes(
    old: &Snapshot,
    new: &Site,
    candidates: &BTreeSet<PageKey>,
    drafts: bool,
) -> ItemChanges {
    let new_at: BTreeMap<PageKeyRef<'_>, &Page> = new
        .pages
        .iter()
        .filter(|p| candidates.contains(p.key().view()))
        .map(|p| (p.key(), p))
        .collect();
    let mut out = ItemChanges::default();
    for key in candidates {
        let before = old.pages.get(key).and_then(|p| p.item.as_ref());
        let after = new_at
            .get(&key.borrowed())
            .and_then(|page| item_hashes(new, page, drafts));
        match (before, after) {
            (None, None) => {}
            (Some(_), None) | (None, Some(_)) => out.membership = true,
            (Some(a), Some(b)) => {
                let keys: BTreeSet<&str> = a.keys().chain(b.keys()).map(String::as_str).collect();
                let mut changed = BTreeSet::new();
                for key in keys {
                    match (a.get(key), b.get(key)) {
                        (Some(x), Some(y)) if !hash_changed(*x, *y) => {}
                        (Some(_), Some(_)) => {
                            changed.insert(key.to_string());
                        }
                        _ => {
                            out.presence = true;
                            changed.insert(key.to_string());
                        }
                    }
                }
                // The value each of its collections sorts by, or the page's path, decides where the item sits.
                let page = new_at[&key.borrowed()];
                let sorted_by = |key: &String| {
                    new.collections.get(key).is_some_and(|def| {
                        let sort = def.sort.strip_prefix('-').unwrap_or(&def.sort);
                        changed.contains(sort)
                    })
                };
                // A `where` can let a page in or leave it out on its own fields.
                if changed.contains("path")
                    || changed.contains("collections")
                    || page.memberships.keys.iter().any(sorted_by)
                {
                    out.membership = true;
                }
                out.fields.append(&mut changed);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use assert_fs::TempDir;

    use super::*;

    fn file_at(dir: &TempDir, modified: SystemTime) -> PathBuf {
        let path = dir.path().join("a.md");
        fs::write(&path, "text").unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        path
    }

    fn whole_second(t: SystemTime) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(t.duration_since(UNIX_EPOCH).unwrap().as_secs())
    }

    #[test]
    fn value_hash_agrees_with_same() {
        let cases: Vec<Dynamic> = vec![
            Dynamic::UNIT,
            true.into(),
            1_i64.into(),
            1.0_f64.into(),
            'a'.into(),
            "a".into(),
            rhai::Array::from([1_i64.into(), "x".into()]).into(),
            Map::from_iter([("k".into(), 1_i64.into())]).into(),
        ];
        // Collections: equal contents in separate `Arc`s, and one differing in an item or in the tree.
        let item =
            |title: &str| Dynamic::from_map(Map::from_iter([("title".into(), title.into())]));
        let tree = |key: &str| Map::from_iter([(key.into(), 1_i64.into())]);
        let collection = |titles: &[&str], key: &str| {
            Dynamic::from(Collection::new(
                titles.iter().map(|t| item(t)).collect(),
                tree(key),
            ))
        };
        let cases: Vec<Dynamic> = cases
            .into_iter()
            .chain([
                collection(&["A", "B"], "blog"),
                collection(&["A", "B"], "blog"),
                collection(&["A", "C"], "blog"),
                collection(&["A", "B"], "news"),
                collection(&[], "blog"),
                rhai::Array::from([item("A"), item("B")]).into(),
            ])
            .collect();
        let at = cases.len() - 6;
        assert!(value_hash(&cases[at]).is_some());
        assert_eq!(value_hash(&cases[at]), value_hash(&cases[at + 1]));
        for other in &cases[at + 2..] {
            assert_ne!(value_hash(&cases[at]), value_hash(other), "{other:?}");
        }
        // A term's pages are positions in an array every term shares: what counts is the items at them, not the
        // positions or the array, which another build lays out differently.
        let shared = |titles: &[&str], at: Vec<u32>| {
            let items = std::sync::Arc::new(titles.iter().map(|t| item(t)).collect());
            Dynamic::from(Collection::of(items, at))
        };
        let plain = Dynamic::from(Collection::new(vec![item("A"), item("B")], Map::new()));
        let terms = [
            shared(&["X", "A", "B"], vec![1, 2]),
            shared(&["B", "A"], vec![1, 0]),
            shared(&["A", "B"], vec![0, 1]),
        ];
        for term in &terms {
            assert!(same(&plain, term), "{term:?}");
            assert_eq!(value_hash(&plain), value_hash(term));
        }
        assert_ne!(
            value_hash(&plain),
            value_hash(&shared(&["A", "B"], vec![1, 0]))
        );
        assert_ne!(
            value_hash(&plain),
            value_hash(&shared(&["A", "B", "C"], vec![0, 2]))
        );
        let cases: Vec<Dynamic> = cases.into_iter().chain(terms).chain([plain]).collect();
        for a in &cases {
            for b in &cases {
                assert_eq!(same(a, b), value_hash(a) == value_hash(b), "{a:?} vs {b:?}");
            }
        }
        assert_ne!(value_hash(&1_i64.into()), value_hash(&1.0_f64.into()));
        assert_ne!(value_hash(&"1".into()), value_hash(&1_i64.into()));
        assert_eq!(value_hash(&Dynamic::from(std::time::Instant::now())), None);
    }

    /// On a file system that keeps whole seconds, a save just after the render began can carry a time just before
    /// it, so the render may have read the old text.
    #[test]
    fn a_whole_second_time_just_before_the_render_is_racy() {
        let dir = TempDir::new().unwrap();
        let second = whole_second(SystemTime::now()) - Duration::from_secs(10);
        let path = file_at(&dir, second);
        let mut prints = Prints::default();
        prints.take(&path, second + Duration::from_millis(400));
        assert!(prints.changed(&path, true));
    }

    /// A file saved well before the render began was read as it is, so it isn't checked again.
    #[test]
    fn a_fine_time_well_before_the_render_is_not_racy() {
        let dir = TempDir::new().unwrap();
        let since = whole_second(SystemTime::now()) - Duration::from_secs(10);
        let path = file_at(
            &dir,
            since - Duration::from_millis(150) + Duration::from_nanos(123),
        );
        let mut prints = Prints::default();
        prints.take(&path, since);
        assert!(!prints.changed(&path, false));
    }

    /// A time in the future, from an archive or a server whose clock runs ahead, can't say anything about the
    /// render, and mustn't make its pages render on every rebuild.
    #[test]
    fn a_time_in_the_future_is_not_racy_forever() {
        let dir = TempDir::new().unwrap();
        let path = file_at(&dir, SystemTime::now() + Duration::from_secs(86_400));
        let mut prints = Prints::default();
        prints.take(&path, SystemTime::now());
        assert!(!prints.changed(&path, false));
        assert!(!prints.changed(&path, false));
    }

    /// A pager hashed in place hashes the same bytes as the `pager` value its page sees, on every page, for a list of
    /// data, of a collection and of each data item, with and without drafts.
    #[test]
    fn a_pager_hashes_as_its_value_does() {
        let dir = TempDir::new().unwrap();
        let write = |rel: &str, text: &str| {
            let path = dir.path().join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        write(
            "data/items.toml",
            "list = [{ a = 1, b = [\"x\", 2.5] }, { a = 2 }, \"three\", 4, true]\n",
        );
        write(
            "content/index.md",
            "---\ntitle: Home\npaginate:\n  from: data.items.list\n  size: 2\n---\n",
        );
        write(
            "content/blog/index.md",
            "---\ntitle: Blog\npaginate:\n  from: collections.blog\n  size: 1\n---\n",
        );
        for n in 1..=3 {
            write(
                &format!("content/blog/{n}.md"),
                &format!("---\ntitle: P{n}\ndraft: {}\n---\n", n == 3),
            );
        }
        write(
            "data/authors.toml",
            "[ann]\nbooks = [{ t = 1 }, \"two\", 3.5]\n[bob]\nbooks = { b = 2, a = [1] }\n",
        );
        write(
            "content/authors/author.md",
            "---\ntitle: A\ngenerate:\n  from: data.authors\n  address: /authors/:slug/\npaginate:\n  from: item.books\n  size: 2\n---\n",
        );
        let site = Site::load(dir.path()).unwrap();
        // The file's own item first, which the first page steps over.
        let mut blog: rhai::Array =
            vec![Map::from_iter([("path".into(), "blog/index.md".into())]).into()];
        for n in 1..=3 {
            let mut item = Map::new();
            item.insert("title".into(), format!("P{n}").into());
            item.insert("path".into(), format!("blog/{n}.md").into());
            blog.push(item.into());
        }
        let blog = crate::script::collection::Collection::new(blog, Map::new());
        let collections = Map::from_iter([("blog".into(), Dynamic::from(blog))]);
        let paged: Vec<&Page> = site.pages.iter().filter(|p| p.pager.is_some()).collect();
        assert_eq!(
            paged.len(),
            3 + 3 + 3,
            "{:?}",
            site.pages.iter().map(|p| p.key()).collect::<Vec<_>>()
        );
        for page in paged {
            for drafts in [false, true] {
                for collections in [&collections, &Map::new()] {
                    let lists = page::Lists {
                        collections,
                        taxonomies: &Map::new(),
                    };
                    let value = page::pager_value(page, lists, drafts).unwrap();
                    assert_eq!(
                        page::pager_hash(page, lists, drafts),
                        Some(PagerHash::of(&value)),
                        "{:?} {drafts}",
                        page.key()
                    );
                }
            }
        }
    }
}
