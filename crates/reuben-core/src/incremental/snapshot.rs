//! What a session keeps of the last load of the site: hashes and sets small enough to write to disk, in place of the
//! whole [`Site`]. The next rebuild compares a fresh load with this.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use xxhash_rust::xxh3::xxh3_64;

use super::changes::{TermHashes, item_fields, item_hash, value_hash};
use crate::config::Config;
use crate::links::{KeptEntries, PageIndex};
use crate::site::{Page, PageKey, PageKeyRef, Site};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Snapshot {
    /// [`config_print`] of the site's config.
    pub config: u64,
    pub items_read: crate::collections::ItemsRead,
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
    pub index: KeptEntries,
    /// Each taxonomy whose terms are read, with the hash of its terms, as [`TermHashes`] gives it. Left out of the
    /// cache when empty, so a site that reads no terms writes the cache it always did.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub taxonomies: BTreeMap<String, Option<u64>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SnapPage {
    pub draft_excluded: bool,
    /// The page's collection item, field to value hash, when it is a member of the build and some script reads
    /// `collections`; `None` otherwise.
    pub item: Option<BTreeMap<String, Option<u64>>>,
    /// The hash of the page's item, when it is in the build and carries a term of a taxonomy whose terms are read,
    /// as [`super::changes::carried_hash`] gives it; `None` otherwise, and then left out of the cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carried: Option<u64>,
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
    /// `prev`; `recompute == None` (or no `prev`) computes every page. An item takes a parse of the page, so this is
    /// what an unchanged page saves.
    #[cfg(test)]
    pub fn of(
        site: &Site,
        code_files: BTreeSet<PathBuf>,
        drafts: bool,
        prev: Option<&Snapshot>,
        recompute: Option<&BTreeSet<PageKey>>,
    ) -> Snapshot {
        let index = site.page_index(drafts);
        let recompute = recompute.map(|r| (r, None));
        Self::next(site, code_files, drafts, prev.cloned(), recompute, &index).0
    }

    /// [`Snapshot::of`], taking `prev` to update in place and `index`, the site's page index, with the hashes of the
    /// terms. Only the pages in `recompute` are looked at: every page that is new, gone or whose own files or terms
    /// changed is in it, so the others' entries stand. It comes with the terms the plan worked out from `prev` and
    /// those pages when some taxonomy's terms are read, which are this snapshot's, with the item hashes they took.
    pub fn next(
        site: &Site,
        code_files: BTreeSet<PathBuf>,
        drafts: bool,
        prev: Option<Snapshot>,
        recompute: Option<(&BTreeSet<PageKey>, Option<TermHashes>)>,
        index: &PageIndex,
    ) -> (Snapshot, TermHashes) {
        let (recompute, planned) = match recompute {
            Some((pages, terms)) => (Some(pages), terms),
            None => (None, None),
        };
        let fresh = planned.as_ref().map(|t| &t.fresh);
        let entry = |page: &Page| {
            let (member, carries) = if site.items_read.any() {
                (
                    site.items_read.reads_member(page),
                    site.items_read.carried(page),
                )
            } else {
                (false, false)
            };
            // The plan already hashed the item of a page that carries terms; otherwise one item serves both, as a
            // page that carries terms may be a member too.
            let planned = fresh.and_then(|f| f.get(&page.source)).filter(|_| carries);
            let fields = (member || (carries && planned.is_none()))
                .then(|| item_fields(site, page, drafts))
                .flatten();
            SnapPage {
                draft_excluded: page.draft_excluded,
                carried: match planned {
                    Some(hash) => *hash,
                    None => fields.as_ref().filter(|_| carries).and_then(item_hash),
                },
                item: fields.filter(|_| member),
            }
        };
        let pages = match prev.zip(recompute) {
            Some((prev, recompute)) => {
                let mut pages = prev.pages;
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
        let terms = match planned {
            Some(terms) => {
                #[cfg(test)]
                assert_eq!(
                    terms.taxonomies,
                    TermHashes::of(site, drafts, |_, page| pages
                        .get(page.key().view())?
                        .carried)
                    .taxonomies,
                    "the plan's terms are the snapshot's"
                );
                terms
            }
            None if site.items_read.taxonomies.is_empty() => TermHashes::default(),
            None => TermHashes::of(site, drafts, |_, page| {
                pages.get(page.key().view())?.carried
            }),
        };
        let snapshot = Snapshot {
            config: config_print(&site.config),
            items_read: site.items_read.clone(),
            collections: defs_print(&site.collections),
            code_files,
            pages,
            data: site
                .data
                .value
                .iter()
                .map(|(k, v)| (k.to_string(), value_hash(v)))
                .collect(),
            index: index.kept_entries(),
            taxonomies: terms.taxonomies.clone(),
        };
        (snapshot, terms)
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
        assert_eq!(
            a.items_read,
            crate::collections::ItemsRead::every_collection()
        );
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
        // A previous snapshot that no load could give, so a kept entry can't pass for a recomputed one.
        let mut prev = fresh.clone();
        for page in prev.pages.values_mut() {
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
            Some(&prev),
            Some(&recompute),
        );
        assert_eq!(next.pages[&a], prev.pages[&a]);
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
        let prev = Snapshot::of(&site, code_files(&site), false, None, None);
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
            Some(&prev),
            Some(&recompute),
        );
        assert_eq!(
            next,
            Snapshot::of(&site, code_files(&site), false, None, None)
        );
        assert_ne!(next, prev);
    }
}
