//! What a session keeps of the last load of the site: hashes and sets small enough to write to disk, in place of the
//! whole [`Site`]. The next rebuild compares a fresh load with this.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use xxhash_rust::xxh3::xxh3_64;

use super::changes::{item_hashes, value_hash};
use crate::config::Config;
use crate::links::{PageIndex, Target};
use crate::site::{Page, PageKey, PageKeyRef, Site};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Snapshot {
    /// [`config_print`] of the site's config.
    pub config: u64,
    pub collections_named: bool,
    /// [`defs_print`] of the site's collections, which also follow the folders of `content/`.
    pub collections: u64,
    /// Every file in a `layouts/`, `includes/` or `modules/` folder of the site or the theme.
    pub code_files: BTreeSet<PathBuf>,
    /// Keyed by page, generators left out as they render nothing. A list of pairs in the cache, as its JSON has no
    /// keys but strings.
    #[serde(with = "super::cache::pairs")]
    pub pages: BTreeMap<PageKey, SnapPage>,
    /// Each top-level `data` key with the hash of its value.
    pub data: BTreeMap<String, Option<u64>>,
    /// The entries of the site's page index.
    pub index: Vec<(PageKey, Target)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SnapPage {
    pub draft_excluded: bool,
    /// The page's collection item, field to value hash, when it is a member of the build and some script reads
    /// `collections`; `None` otherwise.
    pub item: Option<BTreeMap<String, Option<u64>>>,
}

/// A hash of the config. Everything in it is ordered, so two loads of one file agree.
pub(crate) fn config_print(config: &Config) -> u64 {
    xxh3_64(format!("{config:?}").as_bytes())
}

/// A hash of the site's collection definitions.
pub(crate) fn defs_print(defs: &crate::collections::Defs) -> u64 {
    xxh3_64(format!("{defs:?}").as_bytes())
}

impl Snapshot {
    /// The snapshot of `site`, whose code files are `code_files`. Pages outside `recompute` keep their entry from
    /// `old`; `recompute == None` (or no `old`) computes every page. An item takes a parse of the page, so this is
    /// what an unchanged page saves.
    #[cfg(test)]
    pub fn of(
        site: &Site,
        code_files: BTreeSet<PathBuf>,
        drafts: bool,
        old: Option<&Snapshot>,
        recompute: Option<&BTreeSet<PageKey>>,
    ) -> Snapshot {
        let index = site.page_index(drafts);
        Self::next(site, code_files, drafts, old.cloned(), recompute, &index)
    }

    /// [`Snapshot::of`], taking `old` to update in place and `index`, the site's page index. Only the pages in
    /// `recompute` are looked at: every page that is new, gone or whose own files changed is in it, so the others'
    /// entries stand.
    pub fn next(
        site: &Site,
        code_files: BTreeSet<PathBuf>,
        drafts: bool,
        old: Option<Snapshot>,
        recompute: Option<&BTreeSet<PageKey>>,
        index: &PageIndex,
    ) -> Snapshot {
        let entry = |page: &Page| SnapPage {
            draft_excluded: page.draft_excluded,
            item: if site.collections_named {
                item_hashes(site, page, drafts)
            } else {
                None
            },
        };
        let pages = match old.zip(recompute) {
            Some((old, recompute)) => {
                let mut pages = old.pages;
                let mut gone: BTreeSet<PageKeyRef<'_>> =
                    recompute.iter().map(PageKey::borrowed).collect();
                for page in site.pages.iter().filter(|p| p.generator.is_none()) {
                    let key = page.key();
                    if recompute.contains(key.view()) {
                        gone.remove(&key);
                        pages.insert(key.owned(), entry(page));
                    }
                }
                for key in gone {
                    pages.remove(key.view());
                }
                pages
            }
            None => site
                .pages
                .iter()
                .filter(|p| p.generator.is_none())
                .map(|page| (page.key().owned(), entry(page)))
                .collect(),
        };
        Snapshot {
            config: config_print(&site.config),
            collections_named: site.collections_named,
            collections: defs_print(&site.collections),
            code_files,
            pages,
            data: site
                .data
                .value
                .iter()
                .map(|(k, v)| (k.to_string(), value_hash(v)))
                .collect(),
            index: index
                .entries()
                .map(|(key, target)| (key, target.clone()))
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::code_files;
    use super::*;

    fn write(root: &std::path::Path, rel: &str, text: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// Two loads build their maps separately, so any hash-map order in a fingerprint shows up as a difference.
    #[test]
    fn two_loads_of_one_site_give_equal_snapshots() {
        let tmp = assert_fs::TempDir::new().unwrap();
        let root = tmp.path();
        write(
            root,
            "reuben.toml",
            "title = \"T\"\nbase_url = \"https://x.dev/\"\n\n[params]\na = 1\nb = \"two\"\nc = [1, 2]\n\n\
             [collections.blog]\nsort = \"-date\"\n\n[collections.notes]\nsort = \"title\"\n",
        );
        write(
            root,
            "layouts/default.html",
            "<html><body>{{ collections.blog.map(|p| p.title) }}{{ content }}</body></html>\n",
        );
        write(root, "data/menu.toml", "[[items]]\nlabel = \"Home\"\n");
        write(root, "content/index.md", "---\ntitle: Home\n---\nHi\n");
        write(
            root,
            "content/blog/a.md",
            "---\ntitle: A\ndate: 2026-01-01\n---\nA\n",
        );
        write(
            root,
            "content/blog/b.md",
            "---\ntitle: B\ndate: 2026-01-02\n---\nB\n",
        );
        write(root, "content/notes/n.md", "---\ntitle: N\n---\nN\n");
        let a = Site::load(root).unwrap();
        let b = Site::load(root).unwrap();
        assert!(a.collections_named);
        let (sa, sb) = (
            Snapshot::of(&a, code_files(&a), false, None, None),
            Snapshot::of(&b, code_files(&b), false, None, None),
        );
        assert!(sa.pages.values().any(|p| p.item.is_some()));
        assert_eq!(sa, sb);
    }

    #[test]
    fn only_pages_in_recompute_get_a_fresh_entry() {
        let tmp = assert_fs::TempDir::new().unwrap();
        let root = tmp.path();
        write(root, "content/a.md", "---\ntitle: A\n---\nA\n");
        write(root, "content/b.md", "---\ntitle: B\n---\nB\n");
        let site = Site::load(root).unwrap();
        let fresh = Snapshot::of(&site, code_files(&site), false, None, None);
        // An old snapshot that no load could give, so a kept entry can't pass for a recomputed one.
        let mut old = fresh.clone();
        for page in old.pages.values_mut() {
            page.draft_excluded = true;
        }
        let (a, b) = (
            PageKey::new(root.join("content/a.md")),
            PageKey::new(root.join("content/b.md")),
        );
        let recompute = BTreeSet::from([b.clone()]);
        let next = Snapshot::of(
            &site,
            code_files(&site),
            false,
            Some(&old),
            Some(&recompute),
        );
        assert_eq!(next.pages[&a], old.pages[&a]);
        assert_eq!(next.pages[&b], fresh.pages[&b]);
    }

    /// Updated in place across an added, a removed and an edited page, with the changed sources to recompute as the
    /// plan gives them, a snapshot is the one a fresh load gives.
    #[test]
    fn an_updated_snapshot_equals_a_fresh_one() {
        let tmp = assert_fs::TempDir::new().unwrap();
        let root = tmp.path();
        write(
            root,
            "layouts/default.html",
            "{{ collections }}{{ content }}",
        );
        write(root, "content/a.md", "---\ntitle: A\n---\nA\n");
        write(root, "content/b.md", "---\ntitle: B\n---\nB\n");
        write(root, "content/c.md", "---\ntitle: C\n---\nC\n");
        let site = Site::load(root).unwrap();
        let old = Snapshot::of(&site, code_files(&site), false, None, None);
        write(root, "content/b.md", "---\ntitle: B2\n---\nB\n");
        std::fs::remove_file(root.join("content/c.md")).unwrap();
        write(root, "content/d.md", "---\ntitle: D\ndraft: true\n---\nD\n");
        let site = Site::load(root).unwrap();
        let recompute: BTreeSet<PageKey> = ["b", "c", "d"]
            .iter()
            .map(|n| PageKey::new(root.join(format!("content/{n}.md"))))
            .collect();
        let next = Snapshot::of(
            &site,
            code_files(&site),
            false,
            Some(&old),
            Some(&recompute),
        );
        assert_eq!(
            next,
            Snapshot::of(&site, code_files(&site), false, None, None)
        );
        assert_ne!(next, old);
    }
}
