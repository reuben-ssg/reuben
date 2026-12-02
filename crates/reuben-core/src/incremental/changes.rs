//! What changed between two loads of a site: files, `data` keys, collection items and membership.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rhai::{Dynamic, Map};
use serde::{Deserialize, Serialize};
use xxhash_rust::xxh3::Xxh3Default;

use crate::collections;
use crate::page;
use crate::site::{Page, Site};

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

/// Every file the graph depends on, as last seen. Size and modification time are compared first, as Git's index and
/// Cargo do, and the content is hashed only when they differ, when the print is racy, or when the watcher reported
/// the path.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Prints {
    files: HashMap<PathBuf, Print>,
}

impl Prints {
    /// Whether `path` differs from its print, updating the print. A path never seen before, or whose print was
    /// racy, counts as changed. `reported` forces a content comparison.
    pub fn changed(&mut self, path: &Path, reported: bool) -> bool {
        let old = self.files.get(path).cloned();
        let meta = fs::metadata(path).ok().filter(fs::Metadata::is_file);
        let new = match (&old, meta) {
            (_, None) => Print::Missing,
            (
                Some(Print::File {
                    len,
                    modified,
                    hash,
                    racy: false,
                }),
                Some(meta),
            ) if !reported && *len == meta.len() && *modified == meta.modified().ok() => {
                Print::File {
                    len: *len,
                    modified: *modified,
                    hash: *hash,
                    racy: false,
                }
            }
            (_, Some(_)) => print_of(path, SystemTime::now()),
        };
        let changed = match (&old, &new) {
            (None, _) | (Some(Print::File { racy: true, .. }), _) => true,
            (Some(Print::Missing), Print::Missing) => false,
            (Some(Print::File { hash: a, .. }), Print::File { hash: b, .. }) => a != b,
            _ => true,
        };
        self.files.insert(path.to_path_buf(), new);
        changed
    }

    /// Prints `path` as it is after a render that started at `since` and read it. A file modified since then may
    /// have been read before or after the edit, so its print is racy and it counts as changed next time.
    pub fn take(&mut self, path: &Path, since: SystemTime) {
        self.files.insert(path.to_path_buf(), print_of(path, since));
    }

    /// Forgets every print not in `keep`.
    pub fn retain(&mut self, keep: &BTreeSet<&Path>) {
        self.files.retain(|p, _| keep.contains(p.as_path()));
    }
}

/// `path` hashed now; racy when it was modified no earlier than `since`.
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
                racy: modified.is_none_or(|m| m >= since),
            }
        }
        Err(_) => Print::Missing,
    }
}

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
/// missed.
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
    false
}

fn same_map(a: &Map, b: &Map) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|((ka, va), (kb, vb))| ka == kb && same(va, vb))
}

/// The top-level `data` keys whose values differ between two loads.
pub fn changed_data_keys(old: &Map, new: &Map) -> BTreeSet<String> {
    let keys: BTreeSet<&str> = old.keys().chain(new.keys()).map(|k| k.as_str()).collect();
    keys.into_iter()
        .filter(|k| match (old.get(*k), new.get(*k)) {
            (Some(a), Some(b)) => !same(a, b),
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

/// The collection item `page` has in `site`, or `None` when it isn't a member of the build.
fn item(site: &Site, page: &Page, drafts: bool) -> Option<Map> {
    if !(collections::is_member(page) && (drafts || !page.draft_excluded)) {
        return None;
    }
    let pre = site.pre_block(page);
    let mut map = page::page_map(page, &site.config, &pre.toc).ok()?;
    map.insert("summary".into(), pre.summary.clone().into());
    Some(map)
}

/// Compares the items of the pages in `candidates` (sources that changed, appeared or disappeared) between the
/// `old` and `new` loads. Every other page's item is the same in both, since an item comes only from the page's own
/// files and the config, and a config change re-renders everything anyway.
pub fn item_changes(
    old: &Site,
    new: &Site,
    candidates: &BTreeSet<PathBuf>,
    drafts: bool,
) -> ItemChanges {
    let by_source = |site: &Site| -> BTreeMap<PathBuf, usize> {
        site.pages
            .iter()
            .enumerate()
            .filter(|(_, p)| candidates.contains(&p.source))
            .map(|(i, p)| (p.source.clone(), i))
            .collect()
    };
    let (old_at, new_at) = (by_source(old), by_source(new));
    let mut out = ItemChanges::default();
    for source in candidates {
        let before = old_at
            .get(source)
            .and_then(|&i| item(old, &old.pages[i], drafts));
        let after = new_at
            .get(source)
            .and_then(|&i| item(new, &new.pages[i], drafts));
        match (before, after) {
            (None, None) => {}
            (Some(_), None) | (None, Some(_)) => out.membership = true,
            (Some(a), Some(b)) => {
                let keys: BTreeSet<&str> = a.keys().chain(b.keys()).map(|k| k.as_str()).collect();
                for key in keys {
                    match (a.get(key), b.get(key)) {
                        (Some(x), Some(y)) if same(x, y) => {}
                        (Some(_), Some(_)) => {
                            out.fields.insert(key.to_string());
                        }
                        _ => {
                            out.presence = true;
                            out.fields.insert(key.to_string());
                        }
                    }
                }
                // The value a collection sorts by, or the page's path, decides where the item sits.
                let page = &new.pages[new_at[source]];
                let sort = collections::collection_of(&page.rel)
                    .and_then(|folder| new.config.collections.get(&folder)?.sort.clone())
                    .unwrap_or_default();
                let sort = sort.strip_prefix('-').unwrap_or(&sort);
                if out.fields.contains(sort) || out.fields.contains("path") {
                    out.membership = true;
                }
            }
        }
    }
    out
}
