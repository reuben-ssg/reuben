//! The site-wide scan of the site's own code, and the reads of fields no page or data file has.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rayon::prelude::*;
use reuben_a11y::Rule;
use rhai::{Array, Dynamic, Map};

use crate::check::Finding;
use crate::doc::Span;
use crate::incremental::analysis::{self, Unit};
use crate::incremental::graph::{FieldRead, ReadSite, Receiver};
use crate::incremental::{is_code, page_unit, parse_file};
use crate::page::COMPUTED_FIELDS;
use crate::site::{Page, Pool, Site, is_junk};

/// The folders of the site, not its theme, that hold its own code.
const CODE_DIRS: [&str; 3] = ["layouts", "includes", "modules"];

/// One group of the site's own code: a page with its sidecar, or a single layout, include or module file.
#[derive(Debug, Default)]
pub(crate) struct FileScan {
    pub reads: BTreeMap<ReadSite, FieldRead>,
}

/// What a scan of every group found.
#[derive(Debug, Default)]
pub(crate) struct SiteScan {
    pub reads: BTreeMap<ReadSite, FieldRead>,
}

/// One group to scan.
enum Group<'s> {
    Page(&'s Page),
    File(PathBuf),
}

impl Group<'_> {
    fn files(&self) -> Vec<PathBuf> {
        match self {
            Group::Page(page) => std::iter::once(page.source.clone())
                .chain(page.sidecar.clone())
                .collect(),
            Group::File(file) => vec![file.clone()],
        }
    }
}

/// Each group's scan, keyed by its files, with a hash of the text it was made from. A group that doesn't parse is
/// kept as `None`, so it isn't parsed again until it changes.
type Entries = HashMap<Vec<PathBuf>, (u64, Option<Arc<FileScan>>)>;

/// Scans kept between builds while each group's text stays the same.
#[derive(Default)]
pub(crate) struct ScanCache {
    entries: Mutex<Entries>,
    /// How many groups were parsed and analysed rather than reused, for tests.
    #[cfg(test)]
    scanned: std::sync::atomic::AtomicUsize,
}

impl ScanCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Scans every group of the site's own code, reusing entries whose text hasn't changed. Groups that don't
    /// parse are skipped: their parse errors are already reported.
    pub fn scan(&self, site: &Site, pool: &Pool) -> SiteScan {
        let groups = groups(site);
        let scans: Vec<Option<Arc<FileScan>>> = pool.install(|| {
            groups
                .par_iter()
                .map(|group| self.scan_group(site, group))
                .collect()
        });
        let current: HashSet<Vec<PathBuf>> = groups.iter().map(Group::files).collect();
        self.lock().retain(|key, _| current.contains(key));

        let mut reads: BTreeMap<ReadSite, FieldRead> = BTreeMap::new();
        for scan in scans.iter().flatten() {
            for (at, read) in &scan.reads {
                match reads.get_mut(at) {
                    // The same site seen two ways, as the analysis treats one inside a page: nothing is known.
                    Some(seen) if seen != read => {
                        seen.receiver = Receiver::Unknown;
                        seen.data_file = None;
                    }
                    Some(_) => {}
                    None => {
                        reads.insert(at.clone(), read.clone());
                    }
                }
            }
        }
        SiteScan { reads }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Entries> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn scan_group(&self, site: &Site, group: &Group<'_>) -> Option<Arc<FileScan>> {
        let key = group.files();
        let mut hasher = xxhash_rust::xxh3::Xxh3::new();
        hasher.update(&[u8::from(site.config.markdown.math)]);
        let mut sidecar = None;
        let file_text = match group {
            Group::Page(page) => {
                hasher.update(&page.body_line.to_le_bytes());
                hash_text(&mut hasher, &page.body);
                if let Some(path) = &page.sidecar {
                    // An unreadable sidecar skips the group and leaves its old entry alone: the load reports the
                    // sidecar's error, and once it reads again the hash decides whether the entry still holds.
                    let text = read_code(path)?;
                    hash_text(&mut hasher, &text);
                    sidecar = Some((path, text));
                }
                None
            }
            Group::File(file) => {
                let text = read_code(file)?;
                hash_text(&mut hasher, &text);
                Some(text)
            }
        };
        let hash = hasher.digest();
        if let Some((seen, scan)) = self.lock().get(&key)
            && *seen == hash
        {
            return scan.clone();
        }
        #[cfg(test)]
        self.scanned
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

        let units: Option<Vec<Unit>> = match (group, file_text) {
            (Group::Page(page), _) => page_unit(site, page).and_then(|own| {
                let mut units = vec![own];
                if let Some((path, text)) = &sidecar {
                    units.push(parse_file(site, path, text)?);
                }
                Some(units)
            }),
            (Group::File(file), Some(text)) => parse_file(site, file, &text).map(|u| vec![u]),
            (Group::File(_), None) => None,
        };
        let scan = units.map(|units| {
            let refs: Vec<&Unit> = units.iter().collect();
            let mut reads = if refs.iter().all(|u| u.asts.is_empty()) {
                BTreeMap::new()
            } else {
                analysis::analyse(&refs).receivers
            };
            reads.retain(|at, _| own_code(site, &at.file));
            Arc::new(FileScan { reads })
        });
        self.lock().insert(key, (hash, scan.clone()));
        scan
    }

    /// The kept scan of the group made of `files`, for tests.
    #[cfg(test)]
    fn entry(&self, files: &[PathBuf]) -> Option<Arc<FileScan>> {
        self.lock().get(files).and_then(|(_, scan)| scan.clone())
    }

    /// How many groups were scanned rather than reused, for tests.
    #[cfg(test)]
    pub(crate) fn groups_scanned(&self) -> usize {
        self.scanned.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// The `missing-field` findings of `site`: every read in its own code of a page field, data file or data key that
/// nothing has. A page's source and sidecar follow the page's rules, every other file the config's.
pub(crate) fn site_findings(site: &Site, pool: &Pool, cache: &ScanCache) -> Vec<Finding> {
    if !site.config.a11y.is_on(Rule::MissingField) {
        return Vec::new();
    }
    let SiteScan { reads } = cache.scan(site, pool);
    let known = KnownFields::of(site, &reads);
    let page_rules: HashMap<&Path, &reuben_a11y::RuleSet> = site
        .pages
        .iter()
        .flat_map(|p| {
            std::iter::once(p.source.as_path())
                .chain(p.sidecar.as_deref())
                .map(move |file| (file, &p.rules))
        })
        .collect();
    missing_fields(&reads, &known, |file| {
        page_rules
            .get(file)
            .map_or(&site.config.a11y, |rules| *rules)
            .is_on(Rule::MissingField)
    })
}

fn hash_text(hasher: &mut xxhash_rust::xxh3::Xxh3, text: &str) {
    hasher.update(&text.len().to_le_bytes());
    hasher.update(text.as_bytes());
}

/// A regular file's text. Anything else, such as a pipe, might never finish reading.
fn read_code(path: &Path) -> Option<String> {
    if !std::fs::metadata(path).is_ok_and(|m| m.is_file()) {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// Every page under `content/` and every code file in the site's `layouts/`, `includes/` and `modules/`.
fn groups(site: &Site) -> Vec<Group<'_>> {
    let content = site.root.join("content");
    let mut groups: Vec<Group<'_>> = site
        .pages
        .iter()
        .filter(|p| !p.from_static && p.source.starts_with(&content))
        .map(Group::Page)
        .collect();
    // Hidden folders are pruned whole, as the content and data walks prune them.
    let visible =
        |e: &walkdir::DirEntry| e.depth() == 0 || !e.file_name().to_string_lossy().starts_with('.');
    for dir in CODE_DIRS {
        let files = walkdir::WalkDir::new(site.root.join(dir))
            .sort_by_file_name()
            .into_iter()
            .filter_entry(visible)
            .flatten()
            .filter(|e| e.file_type().is_file() && is_code(e.path()) && !is_junk(e.path()))
            .map(|e| Group::File(e.into_path()));
        groups.extend(files);
    }
    groups
}

/// Whether `file` is in the site's own `content/`, `layouts/`, `includes/` or `modules/`.
fn own_code(site: &Site, file: &Path) -> bool {
    std::iter::once("content")
        .chain(CODE_DIRS)
        .any(|dir| file.starts_with(site.root.join(dir)))
}

/// The names a read can be checked against.
#[derive(Debug, Clone, Default)]
pub(crate) struct KnownFields {
    /// Every page's front matter keys, the fields Reuben computes, and every field the site's code assigns.
    pub page: BTreeSet<String>,
    /// Each data file's top-level name, with every key of every map anywhere below it.
    pub data: BTreeMap<String, BTreeSet<String>>,
    /// The properties the script engine has getters for, which a data read may name without naming a key.
    pub getters: BTreeSet<String>,
    /// No page or `_dir.toml` failed to load, so `page` is every page field there is.
    pub pages_complete: bool,
    /// No data file failed to load.
    pub data_complete: bool,
}

impl KnownFields {
    pub fn of(site: &Site, reads: &BTreeMap<ReadSite, FieldRead>) -> Self {
        let mut page: BTreeSet<String> = COMPUTED_FIELDS.iter().map(|s| s.to_string()).collect();
        for p in &site.pages {
            page.extend(p.front_matter.extra.keys().cloned());
        }
        let assigned = reads
            .values()
            .filter(|r| r.write && matches!(r.receiver, Receiver::Page | Receiver::Item));
        page.extend(assigned.map(|r| r.name.clone()));

        let data = site
            .data
            .value
            .iter()
            .map(|(top, value)| {
                let mut keys = BTreeSet::new();
                map_keys(value, &mut keys);
                (top.to_string(), keys)
            })
            .collect();

        let failed_under = |dirs: &[&str]| {
            site.load_errors
                .iter()
                .any(|e| dirs.iter().any(|d| e.path.starts_with(site.root.join(d))))
        };
        Self {
            page,
            data,
            getters: site.engine.getters(),
            pages_complete: !failed_under(&["content", "static"]),
            data_complete: !failed_under(&["data"]),
        }
    }
}

/// Adds the keys of every map in `value`, itself included, nested maps and maps inside arrays too.
fn map_keys(value: &Dynamic, keys: &mut BTreeSet<String>) {
    if let Some(map) = value.read_lock::<Map>() {
        for (key, inner) in map.iter() {
            keys.insert(key.to_string());
            map_keys(inner, keys);
        }
    } else if let Some(array) = value.read_lock::<Array>() {
        for inner in array.iter() {
            map_keys(inner, keys);
        }
    }
}

/// The reads of a page field, data file or data key that nothing has, in read-site order. A switched-off file, an
/// assignment and a read whose receiver isn't known never warn, and nor does a kind of read whose names may be
/// incomplete because something failed to load.
pub(crate) fn missing_fields(
    reads: &BTreeMap<ReadSite, FieldRead>,
    known: &KnownFields,
    rule_on: impl Fn(&Path) -> bool,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (at, read) in reads {
        if read.write {
            continue;
        }
        let name = &read.name;
        // A data value may be an array or a string, whose getters such as `len` read no key.
        if read.receiver == Receiver::Data && known.getters.contains(name) {
            continue;
        }
        let (message, hint) = match (read.receiver, &read.data_file) {
            (Receiver::Page | Receiver::Item, _) => {
                if !known.pages_complete || known.page.contains(name) {
                    continue;
                }
                (
                    format!("no page has a field named `{name}`"),
                    suggest(name, &known.page),
                )
            }
            (Receiver::Data, None) => {
                if !known.data_complete || known.data.contains_key(name) {
                    continue;
                }
                (
                    format!("no data file is named `{name}`"),
                    suggest(name, known.data.keys()),
                )
            }
            (Receiver::Data, Some(top)) => {
                // Below a data file that doesn't exist, the read of the file itself warns.
                let Some(keys) = known.data.get(top) else {
                    continue;
                };
                if !known.data_complete || keys.contains(name) {
                    continue;
                }
                (
                    format!("no map in `data.{top}` has a key named `{name}`"),
                    suggest(name, keys),
                )
            }
            (Receiver::Unknown, _) => continue,
        };
        if !rule_on(&at.file) {
            continue;
        }
        let message = match hint {
            Some(hint) => format!("{message}; did you mean `{hint}`?"),
            None => message,
        };
        findings.push(Finding {
            path: at.file.clone(),
            location: Some(Span {
                line: at.line,
                column: at.column,
            }),
            rule: Rule::MissingField,
            message,
            include: None,
            built: None,
        });
    }
    findings
}

/// The known name nearest `name`: at most two edits away and at most half its length, the alphabetically first of
/// equally near ones.
pub(crate) fn suggest<'a>(
    name: &str,
    known: impl IntoIterator<Item = &'a String>,
) -> Option<&'a str> {
    let limit = (name.chars().count() / 2).min(2);
    known
        .into_iter()
        .filter_map(|k| {
            let d = edit_distance(name, k);
            (d <= limit).then_some((d, k.as_str()))
        })
        .min()
        .map(|(_, k)| k)
}

/// The Levenshtein distance between `a` and `b`, in characters.
pub(crate) fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut row = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            row.push((prev[j] + cost).min(prev[j + 1] + 1).min(row[j] + 1));
        }
        prev = row;
    }
    prev[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site_dir(files: &[(&str, &str)]) -> assert_fs::TempDir {
        use assert_fs::prelude::*;
        let tmp = assert_fs::TempDir::new().unwrap();
        for (path, text) in files {
            tmp.child(path).write_str(text).unwrap();
        }
        tmp
    }

    fn site(line: usize) -> ReadSite {
        ReadSite {
            file: PathBuf::from("content/p.md"),
            line,
            column: 3,
        }
    }

    fn field(name: &str, receiver: Receiver, data_file: Option<&str>, write: bool) -> FieldRead {
        FieldRead {
            name: name.to_string(),
            receiver,
            data_file: data_file.map(str::to_string),
            write,
        }
    }

    fn reads(list: &[(usize, FieldRead)]) -> BTreeMap<ReadSite, FieldRead> {
        list.iter().map(|(l, f)| (site(*l), f.clone())).collect()
    }

    fn known(page: &[&str], data: &[(&str, &[&str])]) -> KnownFields {
        KnownFields {
            page: page.iter().map(|s| s.to_string()).collect(),
            data: data
                .iter()
                .map(|(top, keys)| {
                    (
                        top.to_string(),
                        keys.iter().map(|s| s.to_string()).collect(),
                    )
                })
                .collect(),
            getters: BTreeSet::new(),
            pages_complete: true,
            data_complete: true,
        }
    }

    #[test]
    fn a_getter_on_a_data_value_does_not_warn() {
        let r = reads(&[
            (1, field("len", Receiver::Data, Some("authors"), false)),
            (2, field("len", Receiver::Data, None, false)),
            (3, field("len", Receiver::Page, None, false)),
        ]);
        let mut k = known(&["title"], &[("authors", &["name"])]);
        k.getters.insert("len".to_string());
        let lines: Vec<usize> = missing_fields(&r, &k, all_on)
            .iter()
            .map(|f| f.location.unwrap().line)
            .collect();
        assert_eq!(lines, [3]);
    }

    #[test]
    fn the_engines_getters_are_known() {
        let tmp = site_dir(&[("content/p.md", "---\ntitle: P\n---\nP\n")]);
        let s = Site::load(tmp.path()).unwrap();
        let k = KnownFields::of(&s, &BTreeMap::new());
        assert!(k.getters.contains("len"), "{:?}", k.getters);
        assert!(k.getters.contains("is_empty"), "{:?}", k.getters);
        assert!(!k.getters.iter().any(|g| g.contains('$')));
    }

    fn messages(findings: &[Finding]) -> Vec<String> {
        findings.iter().map(|f| f.message.clone()).collect()
    }

    fn all_on(_: &Path) -> bool {
        true
    }

    #[test]
    fn a_page_read_of_an_unknown_field_warns_with_a_suggestion() {
        let r = reads(&[(4, field("titel", Receiver::Page, None, false))]);
        let found = missing_fields(&r, &known(&["title", "body"], &[]), all_on);
        assert_eq!(found.len(), 1);
        let f = &found[0];
        assert_eq!(
            f.message,
            "no page has a field named `titel`; did you mean `title`?"
        );
        assert_eq!(f.rule, Rule::MissingField);
        assert_eq!(f.path, PathBuf::from("content/p.md"));
        assert_eq!(f.location, Some(Span { line: 4, column: 3 }));
        assert_eq!(f.include, None);
        assert_eq!(f.built, None);
    }

    #[test]
    fn an_item_read_uses_the_page_field_set() {
        let r = reads(&[
            (1, field("titel", Receiver::Item, None, false)),
            (2, field("title", Receiver::Item, None, false)),
            (3, field("zzzzzz", Receiver::Item, None, false)),
        ]);
        let found = missing_fields(&r, &known(&["title"], &[]), all_on);
        assert_eq!(
            messages(&found),
            [
                "no page has a field named `titel`; did you mean `title`?",
                "no page has a field named `zzzzzz`",
            ]
        );
    }

    #[test]
    fn a_known_field_does_not_warn() {
        let r = reads(&[
            (1, field("title", Receiver::Page, None, false)),
            (2, field("authors", Receiver::Data, None, false)),
            (3, field("name", Receiver::Data, Some("authors"), false)),
        ]);
        let k = known(&["title"], &[("authors", &["name"])]);
        assert!(missing_fields(&r, &k, all_on).is_empty());
    }

    #[test]
    fn writes_never_warn() {
        let r = reads(&[
            (1, field("extra", Receiver::Page, None, true)),
            (2, field("extra", Receiver::Item, None, true)),
            (3, field("nope", Receiver::Data, Some("authors"), true)),
        ]);
        let k = known(&["title"], &[("authors", &["name"])]);
        assert!(missing_fields(&r, &k, all_on).is_empty());
    }

    #[test]
    fn an_assigned_name_is_known() {
        let tmp = site_dir(&[("content/p.md", "---\ntitle: P\ncolour: red\n---\nP\n")]);
        let s = Site::load(tmp.path()).unwrap();
        let r = reads(&[
            (1, field("badge", Receiver::Page, None, true)),
            (2, field("badge", Receiver::Page, None, false)),
            (3, field("ribbon", Receiver::Item, None, true)),
            (4, field("ribbon", Receiver::Page, None, false)),
            (5, field("stamp", Receiver::Unknown, None, true)),
        ]);
        let k = KnownFields::of(&s, &r);
        assert!(k.page.contains("badge"));
        assert!(k.page.contains("ribbon"));
        assert!(k.page.contains("colour"));
        assert!(!k.page.contains("stamp"));
        for name in COMPUTED_FIELDS {
            assert!(k.page.contains(name), "{name}");
        }
        assert!(k.pages_complete && k.data_complete);
        assert!(missing_fields(&r, &k, all_on).is_empty());
    }

    #[test]
    fn unknown_receivers_never_warn() {
        let r = reads(&[(1, field("titel", Receiver::Unknown, None, false))]);
        assert!(missing_fields(&r, &known(&["title"], &[]), all_on).is_empty());
    }

    #[test]
    fn a_data_key_missing_from_its_file_warns() {
        let r = reads(&[
            (1, field("nmae", Receiver::Data, Some("authors"), false)),
            (2, field("qqqqqq", Receiver::Data, Some("authors"), false)),
            // A read below a data file that doesn't exist: the read of the file itself warns instead.
            (3, field("name", Receiver::Data, Some("autors"), false)),
        ]);
        let k = known(&["title"], &[("authors", &["name", "bio"])]);
        assert_eq!(
            messages(&missing_fields(&r, &k, all_on)),
            [
                "no map in `data.authors` has a key named `nmae`; did you mean `name`?",
                "no map in `data.authors` has a key named `qqqqqq`",
            ]
        );
    }

    #[test]
    fn a_data_key_in_a_nested_map_or_array_is_known() {
        let tmp = site_dir(&[
            ("content/p.md", "---\ntitle: P\n---\nP\n"),
            (
                "data/authors.toml",
                "[ann]\nname = \"Ann\"\n[ann.links]\nsite = \"a\"\n[[ann.posts]]\nslug = \"x\"\n",
            ),
            ("data/blog/tags.toml", "rust = 1\n"),
        ]);
        let s = Site::load(tmp.path()).unwrap();
        assert!(s.load_errors.is_empty(), "{:#?}", s.load_errors);
        let k = KnownFields::of(&s, &BTreeMap::new());
        let keys: Vec<&str> = k.data["authors"].iter().map(String::as_str).collect();
        assert_eq!(keys, ["ann", "links", "name", "posts", "site", "slug"]);
        let keys: Vec<&str> = k.data["blog"].iter().map(String::as_str).collect();
        assert_eq!(keys, ["rust", "tags"]);
        let r = reads(&[
            (1, field("slug", Receiver::Data, Some("authors"), false)),
            (2, field("site", Receiver::Data, Some("authors"), false)),
        ]);
        assert!(missing_fields(&r, &k, all_on).is_empty());
    }

    #[test]
    fn a_missing_data_file_warns() {
        let r = reads(&[
            (1, field("autors", Receiver::Data, None, false)),
            (2, field("menu", Receiver::Data, None, false)),
        ]);
        let k = known(&[], &[("authors", &["name"])]);
        assert_eq!(
            messages(&missing_fields(&r, &k, all_on)),
            [
                "no data file is named `autors`; did you mean `authors`?",
                "no data file is named `menu`",
            ]
        );
    }

    #[test]
    fn load_errors_suppress_their_warnings() {
        let r = reads(&[
            (1, field("titel", Receiver::Page, None, false)),
            (2, field("titel", Receiver::Item, None, false)),
            (3, field("nmae", Receiver::Data, Some("authors"), false)),
            (4, field("autors", Receiver::Data, None, false)),
        ]);
        let mut k = known(&["title"], &[("authors", &["name"])]);
        k.pages_complete = false;
        let lines: Vec<usize> = missing_fields(&r, &k, all_on)
            .iter()
            .map(|f| f.location.unwrap().line)
            .collect();
        assert_eq!(lines, [3, 4]);
        k.pages_complete = true;
        k.data_complete = false;
        let lines: Vec<usize> = missing_fields(&r, &k, all_on)
            .iter()
            .map(|f| f.location.unwrap().line)
            .collect();
        assert_eq!(lines, [1, 2]);
    }

    #[test]
    fn load_errors_set_completeness() {
        let tmp = site_dir(&[
            ("content/p.md", "---\ntitle: P\n---\nP\n"),
            ("content/bad.md", "---\ntitle: [\n---\nB\n"),
            ("data/ok.toml", "a = 1\n"),
        ]);
        let s = Site::load(tmp.path()).unwrap();
        let k = KnownFields::of(&s, &BTreeMap::new());
        assert!(!k.pages_complete);
        assert!(k.data_complete);

        let tmp = site_dir(&[
            ("content/p.md", "---\ntitle: P\n---\nP\n"),
            ("data/bad.toml", "a = [\n"),
        ]);
        let s = Site::load(tmp.path()).unwrap();
        let k = KnownFields::of(&s, &BTreeMap::new());
        assert!(k.pages_complete);
        assert!(!k.data_complete);
    }

    #[test]
    fn a_switched_off_file_does_not_warn() {
        let mut r = reads(&[(1, field("titel", Receiver::Page, None, false))]);
        r.insert(
            ReadSite {
                file: PathBuf::from("layouts/default.html"),
                line: 2,
                column: 1,
            },
            field("titel", Receiver::Page, None, false),
        );
        let off = |p: &Path| p != Path::new("content/p.md");
        let found = missing_fields(&r, &known(&["title"], &[]), off);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, PathBuf::from("layouts/default.html"));
    }

    #[test]
    fn suggest_prefers_the_nearest_then_alphabetical() {
        // `tile` comes first but is two edits away; `title` is one.
        let names: Vec<String> = ["tile", "title", "date"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(suggest("titlee", &names), Some("title"));
        // `bat` and `cat` are both one edit from `hat`.
        let names: Vec<String> = ["cat", "bat"].iter().map(|s| s.to_string()).collect();
        assert_eq!(suggest("hat", &names), Some("bat"));
    }

    #[test]
    fn suggest_gives_none_for_short_or_far_names() {
        let y = vec!["y".to_string()];
        assert_eq!(suggest("x", &y), None);
        let body = vec!["body".to_string()];
        assert_eq!(suggest("titel", &body), None);
    }

    #[test]
    fn computed_fields_cover_page_map() {
        let tmp = site_dir(&[("content/p.md", "---\ntitle: P\n---\nP\n")]);
        let s = Site::load(tmp.path()).unwrap();
        let page = &s.pages[0];
        assert!(page.front_matter.extra.is_empty());
        let map = crate::page::page_map(page, &s.config, &[]).unwrap();
        for key in map.keys() {
            assert!(COMPUTED_FIELDS.contains(&key.as_str()), "{key}");
        }
        // A collection item adds `summary`.
        assert!(COMPUTED_FIELDS.contains(&"summary"));
    }

    #[test]
    fn scan_reads_pages_sidecars_and_the_sites_code_and_reuses_unchanged_groups() {
        let tmp = site_dir(&[
            ("content/p.md", "---\ntitle: P\n---\n{{ page.titel }}\n"),
            ("content/p.rhai", "let x = page.colour;\n"),
            ("content/broken.md", "---\ntitle: B\n---\n{{ page.( }}\n"),
            (
                "layouts/default.html",
                "<main>{{ page.desc }}{{ content }}</main>\n",
            ),
            ("includes/note.md", "{{ data.menu }}\n"),
            ("modules/m.rhai", "fn f() { 1 }\n"),
        ]);
        let root = tmp.path();
        let s = Site::load(root).unwrap();
        let pool = Pool::new(None);
        let cache = ScanCache::new();
        let scan = cache.scan(&s, &pool);
        let names: BTreeSet<(PathBuf, String)> = scan
            .reads
            .iter()
            .map(|(site, f)| {
                (
                    site.file.strip_prefix(root).unwrap().to_path_buf(),
                    f.name.clone(),
                )
            })
            .collect();
        let want: BTreeSet<(PathBuf, String)> = [
            ("content/p.md", "titel"),
            ("content/p.rhai", "colour"),
            ("layouts/default.html", "desc"),
            ("includes/note.md", "menu"),
        ]
        .iter()
        .map(|(f, n)| (PathBuf::from(f), n.to_string()))
        .collect();
        assert_eq!(names, want);

        let first = cache.entry(&[root.join("content/p.md"), root.join("content/p.rhai")]);
        let again = cache.scan(&s, &pool);
        assert_eq!(again.reads, scan.reads);
        let second = cache.entry(&[root.join("content/p.md"), root.join("content/p.rhai")]);
        assert!(std::sync::Arc::ptr_eq(&first.unwrap(), &second.unwrap()));
    }

    #[test]
    fn scan_leaves_out_theme_files() {
        let tmp = site_dir(&[
            ("reuben.toml", "theme = \"themes/t\"\n"),
            (
                "themes/t/layouts/default.html",
                "<main>{{ page.desc }}{{ content }}</main>\n",
            ),
            ("content/p.md", "---\ntitle: P\n---\nP\n"),
        ]);
        let s = Site::load(tmp.path()).unwrap();
        let scan = ScanCache::new().scan(&s, &Pool::new(None));
        assert!(scan.reads.is_empty(), "{:#?}", scan.reads);
    }

    #[test]
    fn a_hidden_layouts_reads_do_not_warn() {
        let tmp = site_dir(&[
            (
                "layouts/.old/default.html",
                "<main>{{ page.desc }}</main>\n",
            ),
            ("layouts/.draft.html", "<main>{{ page.desc }}</main>\n"),
            ("includes/.wip/note.md", "{{ data.menu }}\n"),
            ("content/p.md", "---\ntitle: P\n---\nP\n"),
        ]);
        let s = Site::load(tmp.path()).unwrap();
        let scan = ScanCache::new().scan(&s, &Pool::new(None));
        let known = KnownFields::of(&s, &scan.reads);
        let found = missing_fields(&scan.reads, &known, all_on);
        assert!(found.is_empty(), "{found:#?}");
        assert!(scan.reads.is_empty(), "{:#?}", scan.reads);
    }
}
