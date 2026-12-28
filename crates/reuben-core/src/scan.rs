//! The site-wide scan of the site's own code: the reads of fields no page or data file has, and the script functions
//! that replace a native one.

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
use crate::incremental::{Piece, file_code, is_code, page_code, parse_code};
use crate::page::COMPUTED_FIELDS;
use crate::script::{Native, Natives, helpers};
use crate::site::{Page, Pool, Site, is_junk};

/// The folders of the site, not its theme, that hold its own code.
const CODE_DIRS: [&str; 3] = ["layouts", "includes", "modules"];

/// One group of the site's own code: a page with its sidecar, or a single folder script, layout, include or module
/// file.
#[derive(Debug, Default)]
pub(crate) struct FileScan {
    pub reads: BTreeMap<ReadSite, FieldRead>,
    pub fns: Vec<ScriptFn>,
}

/// What a scan of every group found.
#[derive(Debug, Default)]
pub(crate) struct SiteScan {
    pub reads: BTreeMap<ReadSite, FieldRead>,
    /// In file and position order.
    pub fns: Vec<ScriptFn>,
}

/// A function the site's own code defines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScriptFn {
    pub file: PathBuf,
    /// The position of the function's name.
    pub location: Span,
    pub name: String,
    pub params: Vec<String>,
    /// The kind of file it's defined in.
    pub origin: Origin,
    /// Declared `private`, so no other script, block or layout gets it.
    pub private: bool,
    /// The body refers to `this`, so it can be called as a method, which counts the receiver as a parameter.
    pub uses_this: bool,
}

/// Where a [`ScriptFn`] is defined.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    /// A page's sidecar.
    Sidecar,
    /// A folder script, which a `_dir.toml` names.
    FolderScript,
    /// A page, layout, include or module.
    Other,
}

/// One group to scan.
enum Group<'s> {
    Page(&'s Page),
    File(PathBuf, Origin),
}

impl Group<'_> {
    fn files(&self) -> Vec<PathBuf> {
        match self {
            Group::Page(page) => std::iter::once(page.source.clone())
                .chain(page.sidecar.clone())
                .collect(),
            Group::File(file, _) => vec![file.clone()],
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

        let mut fns: Vec<ScriptFn> = scans
            .iter()
            .flatten()
            .flat_map(|scan| scan.fns.iter().cloned())
            .collect();
        fns.sort_by(|a, b| {
            let key = |f: &ScriptFn| (f.location.line, f.location.column);
            a.file.cmp(&b.file).then(key(a).cmp(&key(b)))
        });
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
        SiteScan { reads, fns }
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
            Group::File(file, _) => {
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

        // Each file's code, and where it's from.
        let code: Option<Vec<(&Path, Vec<Piece>, Origin)>> = match (group, &file_text) {
            (Group::Page(page), _) => page_code(site, page).and_then(|own| {
                let mut code = vec![(page.source.as_path(), own, Origin::Other)];
                if let Some((path, text)) = &sidecar {
                    code.push((
                        path.as_path(),
                        file_code(site, path, text)?,
                        Origin::Sidecar,
                    ));
                }
                Some(code)
            }),
            (Group::File(file, origin), Some(text)) => {
                file_code(site, file, text).map(|c| vec![(file.as_path(), c, *origin)])
            }
            (Group::File(..), None) => None,
        };
        let units: Option<Vec<Unit>> = code.as_ref().and_then(|code| {
            code.iter()
                .map(|(file, pieces, _)| parse_code(site, file, pieces))
                .collect()
        });
        let scan = code.zip(units).map(|(code, units)| {
            let refs: Vec<&Unit> = units.iter().collect();
            let mut reads = if refs.iter().all(|u| u.asts.is_empty()) {
                BTreeMap::new()
            } else {
                analysis::analyse(&refs).receivers
            };
            reads.retain(|at, _| own_code(site, &at.file));
            let fns = code
                .iter()
                .zip(&units)
                .filter(|((file, ..), _)| own_code(site, file))
                .flat_map(|((file, pieces, origin), unit)| {
                    script_fns(site, file, pieces, unit, *origin)
                })
                .collect();
            Arc::new(FileScan { reads, fns })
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

/// The findings of the scan of `site`'s own code: `missing-field`, every read of a page field, data file or data key
/// that nothing has, and `shadowed-function`, every script function that replaces a native one. A page's source and
/// sidecar follow the page's rules, and never warn when the build leaves the page out as a draft; every other file
/// follows the config's rules. `drafts` is whether the build includes drafts.
pub(crate) fn site_findings(
    site: &Site,
    pool: &Pool,
    cache: &ScanCache,
    drafts: bool,
) -> Vec<Finding> {
    let config = &site.config.a11y;
    let (missing_on, shadowed_on) = (
        config.is_on(Rule::MissingField),
        config.is_on(Rule::ShadowedFunction),
    );
    if !missing_on && !shadowed_on {
        return Vec::new();
    }
    let SiteScan { reads, fns } = cache.scan(site, pool);
    // `None` for a draft the build leaves out.
    let page_rules: HashMap<&Path, Option<&reuben_a11y::RuleSet>> = site
        .pages
        .iter()
        .flat_map(|p| {
            let rules = (drafts || !p.draft_excluded).then_some(&p.rules);
            std::iter::once(p.source.as_path())
                .chain(p.sidecar.as_deref())
                .map(move |file| (file, rules))
        })
        .collect();
    let rule_on = |file: &Path, rule: Rule| match page_rules.get(file) {
        Some(rules) => rules.is_some_and(|r| r.is_on(rule)),
        None => config.is_on(rule),
    };
    let mut findings = Vec::new();
    if missing_on {
        let known = KnownFields::of(site, &reads);
        findings.extend(missing_fields(&reads, &known, |file| {
            rule_on(file, Rule::MissingField)
        }));
    }
    if shadowed_on {
        findings.extend(shadowed_functions(&fns, site.engine.natives(), |file| {
            rule_on(file, Rule::ShadowedFunction)
        }));
        findings.extend(overridden_functions(site, &fns, |file| {
            rule_on(file, Rule::ShadowedFunction)
        }));
    }
    findings
}

/// The functions `unit`, parsed from `pieces`, the code of `file`, defines, each at its name.
fn script_fns(
    site: &Site,
    file: &Path,
    pieces: &[Piece],
    unit: &Unit,
    origin: Origin,
) -> Vec<ScriptFn> {
    let mut fns = Vec::new();
    for ((source, start), (ast, _)) in pieces.iter().zip(&unit.asts) {
        let mut names = None;
        for def in ast.iter_fn_def() {
            // Rhai refuses two functions with one name and number of parameters in one script, so this is the one.
            let at = names
                .get_or_insert_with(|| site.engine.fn_names(source))
                .iter()
                .find(|(name, arity, _)| name == def.name.as_str() && *arity == def.params.len())
                .and_then(|(.., pos)| in_piece(*start, *pos));
            fns.push(ScriptFn {
                file: file.to_path_buf(),
                location: at.unwrap_or(*start),
                name: def.name.to_string(),
                params: def.params.iter().map(ToString::to_string).collect(),
                origin,
                private: def.access == rhai::FnAccess::Private,
                uses_this: refers_to_this(ast, &def.name, def.params.len()),
            });
        }
    }
    fns
}

/// Whether the function `name` with `arity` parameters in `ast` refers to `this`.
fn refers_to_this(ast: &rhai::AST, name: &str, arity: usize) -> bool {
    // Rhai gives no direct access to a function's body, so walk an AST holding only this function.
    let mut only = ast.clone_functions_only();
    only.retain_functions(|_, _, n, a| n == name && a == arity);
    let mut found = false;
    only.walk(&mut |path: &[rhai::ASTNode]| {
        found |= matches!(
            path.last(),
            Some(rhai::ASTNode::Expr(rhai::Expr::ThisPtr(_)))
        );
        !found
    });
    found
}

/// Where `pos`, in a piece of code starting at `start`, is in the piece's file.
fn in_piece(start: Span, pos: rhai::Position) -> Option<Span> {
    let (line, column) = (pos.line()?, pos.position().unwrap_or(1));
    Some(if line == 1 {
        Span {
            line: start.line,
            column: start.column + column - 1,
        }
    } else {
        Span {
            line: start.line + line - 1,
            column,
        }
    })
}

/// The functions in `fns` with the name and number of parameters of a native one, which they replace: inside such a
/// function, a call meant for the native one calls itself. A sidecar or folder script function with the name of one of
/// Reuben's helpers isn't handed to blocks and layouts, so they get the helper instead. A switched-off file never warns.
pub(crate) fn shadowed_functions(
    fns: &[ScriptFn],
    natives: &Natives,
    rule_on: impl Fn(&Path) -> bool,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    for f in fns {
        let (name, arity) = (&f.name, f.params.len());
        // A method call passes its receiver as the first argument, so `fn len() { this.len() }` replaces `len/1`.
        let method_arity = arity + 1;
        let hit = |n: usize| natives.get(&(name.clone(), n)).map(|native| (native, n));
        let declared = arity;
        let Some((native, arity)) =
            hit(arity).or_else(|| f.uses_this.then(|| hit(method_arity)).flatten())
        else {
            continue;
        };
        if !rule_on(&f.file) {
            continue;
        }
        let signature = format!("fn {name}({})", f.params.join(", "));
        let message = match native {
            // Blocks never get a sidecar function that clashes with a helper, whatever the native one is; the sidecar
            // keeps or drops it by its declared parameters, not by the receiver a method call adds.
            _ if f.origin != Origin::Other
                && helpers::clashes_with_helper(natives, name, declared) =>
            {
                let kind = match f.origin {
                    Origin::FolderScript => "a folder script",
                    _ => "a sidecar",
                };
                format!(
                    "`{signature}` in {kind} is hidden by Reuben's helper `{name}/{arity}`, so blocks and layouts call the helper instead; rename it"
                )
            }
            _ => {
                let whose = match native {
                    Native::Helper => "Reuben's helper",
                    Native::BuiltIn => "Rhai's built-in",
                };
                let call = if arity == declared {
                    format!("{name}(..)")
                } else if declared == 0 {
                    format!("this.{name}()")
                } else {
                    format!("this.{name}(..)")
                };
                format!(
                    "`{signature}` replaces {whose} `{name}/{arity}`, so inside it `{call}` calls itself; rename it or change its number of parameters"
                )
            }
        };
        findings.push(Finding {
            path: f.file.clone(),
            instance: None,
            location: Some(f.location),
            rule: Rule::ShadowedFunction,
            message,
            include: None,
            built: None,
        });
    }
    findings
}

/// The functions of a page's folder scripts and sidecar that replace one of the same name and number of parameters
/// in a script that runs before them, each found once at the later definition however many pages run both. A
/// private function goes to no other script, and one named after a helper to no block, so neither replaces nor is
/// replaced. A switched-off file never warns.
pub(crate) fn overridden_functions(
    site: &Site,
    fns: &[ScriptFn],
    rule_on: impl Fn(&Path) -> bool,
) -> Vec<Finding> {
    let natives = site.engine.natives();
    let mut by_file: HashMap<&Path, Vec<&ScriptFn>> = HashMap::new();
    for f in fns {
        let passed_on =
            !f.private && !helpers::clashes_with_helper(natives, &f.name, f.params.len());
        if passed_on {
            by_file.entry(f.file.as_path()).or_default().push(f);
        }
    }
    if by_file.is_empty() {
        return Vec::new();
    }
    let shown = |p: &Path| {
        p.strip_prefix(&site.root)
            .unwrap_or(p)
            .display()
            .to_string()
    };
    let content = site.root.join("content");
    // Each later definition is found once for each `_dir.toml` or sidecar's page it replaces an earlier one for.
    let mut seen: HashSet<(&Path, &str, usize, String)> = HashSet::new();
    let mut findings = Vec::new();
    for page in site.pages.iter().filter(|p| !p.from_static) {
        // Two folders can run the same scripts, so each page's chain is walked; `seen` keeps one finding each.
        if page.scripts.is_empty() {
            continue;
        }
        let mut defined: HashMap<(&str, usize), &Path> = HashMap::new();
        for file in page
            .scripts
            .iter()
            .map(PathBuf::as_path)
            .chain(page.sidecar.as_deref())
        {
            for f in by_file.get(file).into_iter().flatten() {
                let key = (f.name.as_str(), f.params.len());
                let Some(earlier) = defined.insert(key, file) else {
                    continue;
                };
                if earlier == file || !rule_on(file) {
                    continue;
                }
                let whom = if page.sidecar.as_deref() == Some(file) {
                    format!("for `{}`", shown(&page.source))
                } else {
                    // The `_dir.toml` above the page that names it: a script can be named only once on one folder path.
                    let named_by = site
                        .dir_scripts
                        .iter()
                        .filter(|(dir_toml, list)| {
                            list.iter().any(|s| s == file)
                                && dir_toml
                                    .parent()
                                    .is_some_and(|d| page.source.starts_with(d))
                        })
                        .map(|(dir_toml, _)| dir_toml.as_path())
                        .next()
                        .unwrap_or(content.as_path());
                    format!("for the pages beneath `{}`", shown(named_by))
                };
                if !seen.insert((file, key.0, key.1, whom.clone())) {
                    continue;
                }
                findings.push(Finding {
                        path: file.to_path_buf(),
                        instance: None,
                        location: Some(f.location),
                        rule: Rule::ShadowedFunction,
                        message: format!(
                            "`fn {}({})` here replaces the one in `{}` {whom}; rename one if both are meant to stay",
                            f.name,
                            f.params.join(", "),
                            shown(earlier)
                        ),
                        include: None,
                        built: None,
                    });
            }
        }
    }
    let at = |f: &Finding| f.location.map(|l| (l.line, l.column));
    findings.sort_by(|a, b| (&a.path, at(a), &a.message).cmp(&(&b.path, at(b), &b.message)));
    findings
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
        // A generated page's code is its generator's, and a numbered page's is its file's first, which are in the pages
        // too.
        .filter(|p| !p.from_static && !p.is_derived() && p.source.starts_with(&content))
        .map(Group::Page)
        .collect();
    // Pages in one folder share their folder scripts, so each is one group however many pages run it.
    let scripts: BTreeSet<&Path> = site
        .pages
        .iter()
        .flat_map(|p| p.scripts.iter().map(PathBuf::as_path))
        .collect();
    groups.extend(
        scripts
            .into_iter()
            .map(|s| Group::File(s.to_path_buf(), Origin::FolderScript)),
    );
    // Ignored folders are pruned whole, as the content and data walks prune them.
    let ignore = &site.config.ignore;
    for dir in CODE_DIRS {
        let top = site.root.join(dir);
        if ignore.ignores_at(&site.root, &top).is_some() {
            continue;
        }
        let files = walkdir::WalkDir::new(top)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(ignore.keeps(&site.root))
            .flatten()
            .filter(|e| e.file_type().is_file() && is_code(e.path()) && !is_junk(e.path()))
            .map(|e| Group::File(e.into_path(), Origin::Other));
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
            instance: None,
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
        let map = crate::page::page_map(page, &s.config, &[], false).unwrap();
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
    fn a_generate_file_is_scanned_once_however_many_pages_it_makes() {
        let tmp = site_dir(&[
            ("data/team.toml", "[alice]\n\n[bob]\n\n[carol]\n"),
            (
                "content/team/member.md",
                "---\ntitle: T\ngenerate:\n  from: data.team\n  address: /team/:slug/\n---\n{{ page.titel }}\n",
            ),
            ("content/team/member.rhai", "let x = page.colour;\n"),
        ]);
        let s = Site::load(tmp.path()).unwrap();
        assert_eq!(s.pages.len(), 4);
        let cache = ScanCache::new();
        let scan = cache.scan(&s, &Pool::new(None));
        assert_eq!(cache.groups_scanned(), 1);
        let names: Vec<&str> = scan.reads.values().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["titel", "colour"]);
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

    fn script_fn(name: &str, params: &[&str], in_sidecar: bool) -> ScriptFn {
        ScriptFn {
            file: PathBuf::from(if in_sidecar {
                "content/p.rhai"
            } else {
                "content/p.md"
            }),
            location: Span { line: 2, column: 4 },
            name: name.to_string(),
            params: params.iter().map(|s| s.to_string()).collect(),
            origin: if in_sidecar {
                Origin::Sidecar
            } else {
                Origin::Other
            },
            private: false,
            uses_this: false,
        }
    }

    fn natives() -> Natives {
        [
            (("escape", 1), Native::Helper),
            (("include", 1), Native::Helper),
            (("len", 1), Native::BuiltIn),
            (("sort_by", 2), Native::Helper),
        ]
        .into_iter()
        .map(|((n, a), k)| ((n.to_string(), a), k))
        .collect()
    }

    #[test]
    fn a_function_with_a_natives_name_and_arity_warns() {
        let found = shadowed_functions(&[script_fn("escape", &["s"], false)], &natives(), all_on);
        assert_eq!(found.len(), 1);
        let f = &found[0];
        assert_eq!(
            f.message,
            "`fn escape(s)` replaces Reuben's helper `escape/1`, so inside it `escape(..)` calls itself; rename it or change its number of parameters"
        );
        assert_eq!(f.rule, Rule::ShadowedFunction);
        assert_eq!(f.path, PathBuf::from("content/p.md"));
        assert_eq!(f.location, Some(Span { line: 2, column: 4 }));
    }

    #[test]
    fn a_method_style_function_shadowing_a_native_warns() {
        let f = ScriptFn {
            uses_this: true,
            ..script_fn("len", &[], false)
        };
        assert_eq!(shadowed_functions(&[f], &natives(), all_on).len(), 1);
    }

    #[test]
    fn a_zero_arity_function_without_this_checks_only_its_arity() {
        let fns = [script_fn("len", &[], false)];
        assert!(shadowed_functions(&fns, &natives(), all_on).is_empty());
    }

    #[test]
    fn another_arity_or_name_is_silent() {
        let fns = [
            script_fn("escape", &["a", "b"], false),
            script_fn("escape", &[], false),
            script_fn("escaped", &["s"], false),
        ];
        assert!(shadowed_functions(&fns, &natives(), all_on).is_empty());
    }

    #[test]
    fn a_built_in_is_named_as_rhais() {
        let found = shadowed_functions(&[script_fn("len", &["s"], false)], &natives(), all_on);
        assert_eq!(
            messages(&found),
            [
                "`fn len(s)` replaces Rhai's built-in `len/1`, so inside it `len(..)` calls itself; rename it or change its number of parameters"
            ]
        );
    }

    #[test]
    fn a_sidecar_function_named_after_a_helper_is_hidden_from_blocks() {
        let fns = [
            script_fn("escape", &["text"], true),
            // Rhai has a `sort_by/2` too, but blocks never get a sidecar function that clashes with a helper.
            script_fn("sort_by", &["items", "key"], true),
            // Blocks do get a sidecar's `include` and `len`: Reuben hides only its own helpers.
            script_fn("include", &["name"], true),
            script_fn("len", &["s"], true),
        ];
        assert_eq!(
            messages(&shadowed_functions(&fns, &natives(), all_on)),
            [
                "`fn escape(text)` in a sidecar is hidden by Reuben's helper `escape/1`, so blocks and layouts call the helper instead; rename it",
                "`fn sort_by(items, key)` in a sidecar is hidden by Reuben's helper `sort_by/2`, so blocks and layouts call the helper instead; rename it",
                "`fn include(name)` replaces Reuben's helper `include/1`, so inside it `include(..)` calls itself; rename it or change its number of parameters",
                "`fn len(s)` replaces Rhai's built-in `len/1`, so inside it `len(..)` calls itself; rename it or change its number of parameters",
            ]
        );
    }

    #[test]
    fn a_sidecar_function_with_a_helper_name_but_other_arity_is_not_hidden() {
        let fns = [script_fn("escape", &["text", "quote"], true)];
        assert!(shadowed_functions(&fns, &natives(), all_on).is_empty());
    }

    #[test]
    fn a_switched_off_file_has_no_shadowed_functions() {
        let fns = [
            script_fn("escape", &["s"], false),
            script_fn("len", &["s"], true),
        ];
        let off = |p: &Path| p != Path::new("content/p.md");
        let found = shadowed_functions(&fns, &natives(), off);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, PathBuf::from("content/p.rhai"));
    }

    #[test]
    fn the_engine_knows_helpers_and_built_ins() {
        let tmp = site_dir(&[("content/p.md", "---\ntitle: P\n---\nP\n")]);
        let s = Site::load(tmp.path()).unwrap();
        let natives = s.engine.natives();
        let kind = |n: &str, a: usize| natives.get(&(n.to_string(), a)).copied();
        assert_eq!(kind("escape", 1), Some(Native::Helper));
        assert_eq!(kind("include", 2), Some(Native::Helper));
        assert_eq!(kind("url_for", 1), Some(Native::Helper));
        // Rhai has a `sort_by/2` as well, but a name in `helpers::NAMES` is always Reuben's.
        assert_eq!(kind("sort_by", 2), Some(Native::Helper));
        assert_eq!(kind("len", 1), Some(Native::BuiltIn));
        assert_eq!(kind("max", 2), Some(Native::BuiltIn));
        // Reuben adds these to collections and `Html`, but Rhai has them already.
        assert_eq!(kind("to_string", 1), Some(Native::BuiltIn));
        assert_eq!(kind("filter", 2), Some(Native::BuiltIn));
        assert_eq!(kind("escape", 2), None);
        assert!(
            natives.keys().all(
                |(n, _)| !n.contains('$') && n.chars().all(|c| c.is_alphanumeric() || c == '_')
            ),
            "{natives:?}"
        );
    }

    #[test]
    fn fn_names_find_each_definition_past_strings() {
        let tmp = site_dir(&[("content/p.md", "---\ntitle: P\n---\nP\n")]);
        let s = Site::load(tmp.path()).unwrap();
        let got: Vec<(String, usize, Option<usize>, Option<usize>)> = s
            .engine
            .fn_names("\n\nfn three() { 3 }\nlet s = `a ${#{x: 1}.x} fn no(a) {}`;\nprivate fn two(a, b) { a }\n")
            .into_iter()
            .map(|(n, a, p)| (n, a, p.line(), p.position()))
            .collect();
        assert_eq!(
            got,
            [
                ("three".to_string(), 0, Some(3), Some(4)),
                ("two".to_string(), 2, Some(5), Some(12)),
            ]
        );
    }

    #[test]
    fn scan_finds_each_function_at_its_name() {
        let tmp = site_dir(&[
            (
                "content/p.md",
                "---\ntitle: P\n---\nA {{ fn one(a) { a } }}\n\n{{\nlet x = `${1}`;\n  private fn two(a, b) { a }\n}}\n",
            ),
            ("content/p.rhai", "\n\nfn three() { 3 }\n"),
            ("modules/m.rhai", "fn four(x) { x }\n"),
        ]);
        let root = tmp.path();
        let s = Site::load(root).unwrap();
        let scan = ScanCache::new().scan(&s, &Pool::new(None));
        let got: Vec<(PathBuf, String, Vec<String>, usize, usize, bool)> = scan
            .fns
            .iter()
            .map(|f| {
                (
                    f.file.strip_prefix(root).unwrap().to_path_buf(),
                    f.name.clone(),
                    f.params.clone(),
                    f.location.line,
                    f.location.column,
                    f.origin == Origin::Sidecar,
                )
            })
            .collect();
        let p = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            got,
            [
                ("content/p.md".into(), "one".into(), p(&["a"]), 4, 9, false),
                (
                    "content/p.md".into(),
                    "two".into(),
                    p(&["a", "b"]),
                    8,
                    14,
                    false
                ),
                ("content/p.rhai".into(), "three".into(), p(&[]), 3, 4, true),
                (
                    "modules/m.rhai".into(),
                    "four".into(),
                    p(&["x"]),
                    1,
                    4,
                    false
                ),
            ]
        );
    }

    /// The `shadowed-function` and `missing-field` findings for the site of `files`, each as its file under the root,
    /// its line and its message.
    fn script_findings(files: &[(&str, &str)]) -> Vec<(String, usize, String)> {
        let tmp = site_dir(files);
        let lint = crate::site::LoadOptions {
            lint: true,
            ..Default::default()
        };
        let s = Site::load_with(tmp.path(), &lint).unwrap();
        assert!(s.load_errors.is_empty(), "{:#?}", s.load_errors);
        site_findings(&s, &Pool::new(None), &ScanCache::new(), false)
            .into_iter()
            .map(|f| {
                let file = f
                    .path
                    .strip_prefix(tmp.path())
                    .unwrap()
                    .display()
                    .to_string();
                (file, f.location.map_or(0, |l| l.line), f.message)
            })
            .collect()
    }

    #[test]
    fn a_later_definition_warns() {
        let mut files = vec![
            (
                "content/_dir.toml",
                "scripts = [\"site.rhai\"]\n".to_string(),
            ),
            ("content/site.rhai", "fn label() { \"site\" }\n".to_string()),
            (
                "content/blog/_dir.toml",
                "scripts = [\"blog.rhai\"]\n".to_string(),
            ),
            (
                "content/blog/blog.rhai",
                "\nfn label() { \"blog\" }\nprivate fn tidy() { 1 }\n".to_string(),
            ),
        ];
        let names: Vec<String> = (0..20).map(|i| format!("content/blog/p{i}.md")).collect();
        for name in &names {
            files.push((name.as_str(), "---\ntitle: P\n---\nP\n".to_string()));
        }
        let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
        assert_eq!(
            script_findings(&files),
            [(
                "content/blog/blog.rhai".to_string(),
                2,
                "`fn label()` here replaces the one in `content/site.rhai` for the pages beneath `content/blog/_dir.toml`; rename one if both are meant to stay".to_string()
            )]
        );
    }

    #[test]
    fn a_shared_script_warns_for_each_folder_and_once_for_many_sidecars() {
        let found = script_findings(&[
            ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
            ("content/site.rhai", "fn label() { \"site\" }\n"),
            ("content/x/_dir.toml", "scripts = [\"../shared.rhai\"]\n"),
            ("content/y/_dir.toml", "scripts = [\"../shared.rhai\"]\n"),
            ("content/shared.rhai", "fn label() { \"shared\" }\n"),
            ("content/x/a.md", "---\ntitle: A\n---\nA\n"),
            ("content/x/a.rhai", "let a = 1;\n"),
            ("content/x/b.md", "---\ntitle: B\n---\nB\n"),
            ("content/x/b.rhai", "let b = 1;\n"),
            ("content/y/c.md", "---\ntitle: C\n---\nC\n"),
        ]);
        let whom: Vec<&str> = found
            .iter()
            .map(|(file, _, m)| {
                assert_eq!(file, "content/shared.rhai");
                m.split(" for ").nth(1).unwrap()
            })
            .collect();
        assert_eq!(
            whom,
            [
                "the pages beneath `content/x/_dir.toml`; rename one if both are meant to stay",
                "the pages beneath `content/y/_dir.toml`; rename one if both are meant to stay",
            ]
        );
    }

    #[test]
    fn two_folders_running_the_same_scripts_each_warn() {
        let found = script_findings(&[
            ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
            ("content/site.rhai", "fn label() { \"site\" }\n"),
            ("content/x/_dir.toml", "scripts = [\"../shared.rhai\"]\n"),
            ("content/y/_dir.toml", "scripts = [\"../shared.rhai\"]\n"),
            ("content/shared.rhai", "fn label() { \"shared\" }\n"),
            ("content/x/a.md", "---\ntitle: A\n---\nA\n"),
            ("content/y/c.md", "---\ntitle: C\n---\nC\n"),
        ]);
        let named: Vec<bool> = ["content/x/_dir.toml", "content/y/_dir.toml"]
            .iter()
            .map(|d| found.iter().any(|(.., m)| m.contains(d)))
            .collect();
        assert_eq!(named, [true, true], "{found:#?}");
        assert_eq!(found.len(), 2, "{found:#?}");
    }

    #[test]
    fn a_private_or_hidden_function_replaces_nothing() {
        let found = script_findings(&[
            ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
            (
                "content/site.rhai",
                "private fn label() { 1 }\nfn keep(a) { a }\nfn escape(s) { s }\n",
            ),
            ("content/blog/_dir.toml", "scripts = [\"blog.rhai\"]\n"),
            (
                "content/blog/blog.rhai",
                "fn label() { 2 }\nprivate fn keep(a) { a }\nfn escape(s) { s }\n",
            ),
            ("content/blog/a.md", "---\ntitle: A\n---\nA\n"),
        ]);
        // The helper-named `escape`s are hidden from blocks, which is reported, but neither replaces the other.
        assert!(
            found.iter().all(|(.., m)| !m.contains("here replaces")),
            "{found:#?}"
        );
        assert_eq!(found.len(), 2, "{found:#?}");
    }

    #[test]
    fn a_sidecar_override_warns_under_the_pages_rules() {
        let files = |a11y: &str| {
            script_findings(&[
                ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
                ("content/site.rhai", "fn label() { \"site\" }\n"),
                ("content/a.rhai", "fn label() { \"page\" }\n"),
                ("content/a.md", &format!("---\ntitle: A\n{a11y}---\nA\n")),
            ])
        };
        assert_eq!(
            files(""),
            [(
                "content/a.rhai".to_string(),
                1,
                "`fn label()` here replaces the one in `content/site.rhai` for `content/a.md`; rename one if both are meant to stay".to_string()
            )]
        );
        assert!(files("a11y:\n  disable: [shadowed-function]\n").is_empty());
    }

    #[test]
    fn a_folder_script_follows_the_configs_rules() {
        let files = [
            ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
            ("content/site.rhai", "fn label() { \"site\" }\n"),
            (
                "content/blog/_dir.toml",
                "scripts = [\"blog.rhai\"]\na11y.disable = [\"shadowed-function\"]\n",
            ),
            (
                "content/blog/blog.rhai",
                "fn label() { \"blog\" }\nfn len(s) { 0 }\n",
            ),
            ("content/blog/a.md", "---\ntitle: A\n---\nA\n"),
        ];
        let found = script_findings(&files);
        assert_eq!(found.len(), 2, "{found:#?}");
        let mut with_config = files.to_vec();
        with_config.push(("reuben.toml", "[a11y]\ndisable = [\"shadowed-function\"]\n"));
        assert!(script_findings(&with_config).is_empty());
    }

    #[test]
    fn a_folder_script_shadowing_a_native_warns() {
        let found = script_findings(&[
            ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
            ("content/site.rhai", "fn len(s) { 0 }\nfn escape(s) { s }\n"),
            ("content/a.md", "---\ntitle: A\n---\nA\n"),
        ]);
        let messages: Vec<&str> = found.iter().map(|(.., m)| m.as_str()).collect();
        assert_eq!(
            messages,
            [
                "`fn len(s)` replaces Rhai's built-in `len/1`, so inside it `len(..)` calls itself; rename it or change its number of parameters",
                "`fn escape(s)` in a folder script is hidden by Reuben's helper `escape/1`, so blocks and layouts call the helper instead; rename it",
            ]
        );
    }

    #[test]
    fn missing_field_reads_in_a_folder_script_are_checked() {
        let found = script_findings(&[
            ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
            ("content/site.rhai", "let t = page.titel;\n"),
            ("content/a.md", "---\ntitle: A\n---\nA\n"),
        ]);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].0, "content/site.rhai");
        assert!(found[0].2.contains("titel"), "{found:#?}");
    }

    #[test]
    fn an_ignored_layouts_reads_do_not_warn() {
        let tmp = site_dir(&[
            (
                "reuben.toml",
                "ignore = [\"layouts/**/.*\", \"includes/**/.*\"]\n",
            ),
            (
                "layouts/.prev/default.html",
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
