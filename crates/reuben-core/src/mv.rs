//! `reuben mv`: works out a move of a page, a folder or a static file in full before anything on disk changes.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::num::NonZeroU32;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use crate::address::{Facts, Pattern};
use crate::assets::percent_encode;
use crate::css::is_partial_css;
use crate::dirs::{self, DirDefaults};
use crate::error::{Error, ErrorKind};
use crate::frontmatter;
use crate::generate::{MarkedError, UnmadeItem};
use crate::linkspan::{self, DestKind, Shape};
use crate::rhai_literals;
use crate::route::route_for_address;
use crate::script::bindings;
use crate::site::{
    InstanceItem, Page, PageKeyRef, PageKind, RouteFailure, Routed, Site, check_file_names,
    content_walk_loads, is_junk, is_static_sidecar, output_key, route_page, same_file,
};
use crate::{check, config, fmedit, links, redirects, splice};

/// A move, with both paths relative to the site root, such as `content/a.md` to `content/blog/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveRequest {
    pub from: PathBuf,
    pub to: PathBuf,
}

/// What a moved file is to the build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MovedKind {
    /// A Markdown page.
    Page,
    /// A file with front matter that isn't Markdown, under `content/` or `static/`.
    Template,
    /// A file copied from `static/`.
    Static,
    /// A file copied from `content/` that isn't a page.
    Asset,
}

/// One page, template, static file or content asset that a move takes somewhere else, with paths relative to the
/// site root and site-relative URLs (no base path).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moved {
    pub kind: MovedKind,
    pub source: PathBuf,
    pub dest: PathBuf,
    pub prev_url: String,
    pub url: String,
    /// The page's sidecar script, which moves with it, as (source, dest).
    pub sidecar: Option<(PathBuf, PathBuf)>,
}

/// Something that stops a move. Paths are relative to the site root.
#[derive(Debug, thiserror::Error)]
pub enum MoveProblem {
    #[error("`{}` doesn't exist", slashed(path))]
    NoSource { path: PathBuf },
    #[error("`{}` isn't under content/ or static/", slashed(path))]
    Outside { path: PathBuf },
    #[error(
        "`{}` and `{}` aren't both under content/ or both under static/",
        slashed(from),
        slashed(to)
    )]
    Across { from: PathBuf, to: PathBuf },
    #[error(
        "`{}` isn't a page, a folder or a static file; move the page or folder it belongs to",
        slashed(path)
    )]
    NotMovable { path: PathBuf },
    #[error(
        "`{}` takes its address from its name, so nothing can move from or onto it",
        slashed(path)
    )]
    FixedName { path: PathBuf },
    #[error("`{}` is a symbolic link, which `mv` doesn't follow", slashed(path))]
    Symlink { path: PathBuf },
    #[error(
        "`{}` and `{}` are on different filesystems, so they can't be renamed",
        slashed(from),
        slashed(to)
    )]
    OtherDevice { from: PathBuf, to: PathBuf },
    #[error("`{}` can't move into itself, at `{}`", slashed(from), slashed(to))]
    IntoItself { from: PathBuf, to: PathBuf },
    /// What moves to `path`, or nothing for a sidecar a moved page would gain, finds `existing` there, which is
    /// `path` itself or a name for it in another case.
    #[error("{}", exists_message(from, path, existing))]
    DestinationExists {
        from: PathBuf,
        path: PathBuf,
        existing: PathBuf,
    },
    #[error("`{}` is already where it would move to", slashed(path))]
    SamePlace { path: PathBuf },
    #[error(
        "`{}` can't be made, because `{}` is a file",
        slashed(path),
        slashed(file)
    )]
    ParentIsAFile { path: PathBuf, file: PathBuf },
    #[error(
        "`{}` would be something else at `{}`: a name the build skips, a script, or another type of page",
        slashed(path),
        slashed(dest)
    )]
    ChangesKind { path: PathBuf, dest: PathBuf },
    #[error(
        "`{}` is a config file another config file includes; move it by hand and change what names it",
        slashed(path)
    )]
    ConfigFile { path: PathBuf },
    #[error(
        "`{}` is ignored by `ignore` (`{glob}`), so the build never reads it",
        slashed(path)
    )]
    Ignored { path: PathBuf, glob: String },
    #[error("`mv` couldn't read {0}")]
    Unreadable(Error),
    #[error(
        "{}:{line}: `mv` can't tell where this link's destination is written",
        slashed(path)
    )]
    CantLocate { path: PathBuf, line: usize },
    #[error(
        "{}:{line}: a block makes part of this link, so `mv` can't tell whether it points at what moves",
        slashed(path)
    )]
    Placeholder { path: PathBuf, line: usize },
    #[error("the site doesn't load cleanly, so `mv` can't see every link: {0}")]
    LoadError(Error),
    #[error("at its new place, {0}")]
    NewPlace(Error),
    #[error("`{}` can't take the alias `{alias}`: {reason}", slashed(page))]
    BadAlias {
        page: PathBuf,
        alias: String,
        reason: String,
    },
    #[error(
        "`{}` can't take its previous address as an alias: {reason}; add it to `aliases` by hand and run `mv` again",
        slashed(page)
    )]
    FrontMatter { page: PathBuf, reason: String },
    #[error("after the move, {0}")]
    WouldCollide(Error),
    #[error(
        "`{}` is a draft after the move, which the build leaves out, but {} {} to it",
        slashed(page),
        linked_from.iter().map(|p| format!("`{}`", slashed(p))).collect::<Vec<_>>().join(", "),
        if linked_from.len() == 1 { "links" } else { "link" }
    )]
    Draft {
        page: PathBuf,
        linked_from: Vec<PathBuf>,
    },
    #[error(
        "{}:{line}: `{text}` names a page that moves, in a script `mv` doesn't rewrite; change it by hand and run `mv` again",
        slashed(file)
    )]
    SourceReference {
        file: PathBuf,
        line: usize,
        text: String,
    },
    #[error(
        "{}:{line}: `{name}` would name another file after the move; change it by hand and run `mv` again",
        slashed(file)
    )]
    RelativeName {
        file: PathBuf,
        line: usize,
        name: String,
    },
    #[error(
        "{}:{line}: `{text}` names a file that moves, where `mv` doesn't rewrite it; change it by hand and run `mv` again",
        slashed(file)
    )]
    StaticReference {
        file: PathBuf,
        line: usize,
        text: String,
    },
    #[error(
        "{}: `{key}` can't be renamed with the folder it names: {reason}; rename it by hand and run `mv` again",
        slashed(file)
    )]
    CollectionKey {
        file: PathBuf,
        key: String,
        reason: String,
    },
    #[error("{}", read_by(name, new.as_deref(), files))]
    CollectionReadBy {
        name: String,
        /// The collection's name after the move, or `None` when it would be gone.
        new: Option<String>,
        files: Vec<(PathBuf, usize)>,
    },
    #[error(
        "{}: `{key}` names what moves, but `mv` can't rewrite it: {reason}; change it by hand and run `mv` again",
        slashed(file)
    )]
    ConfigValue {
        file: PathBuf,
        key: String,
        reason: String,
    },
    #[error(
        "`{}` would make the folder script `{}` its sidecar; give the page another name",
        slashed(page),
        slashed(script)
    )]
    SidecarOntoScript { page: PathBuf, script: PathBuf },
    /// A `_dir.toml` names a folder script that a list above its folder would name too after the move.
    #[error(
        "{}: `scripts`: `{}` would be a folder script of `{}` too, so it would run twice for the pages here; remove it \
         from one of them first",
        slashed(file),
        slashed(script),
        slashed(outer)
    )]
    ScriptTwice {
        file: PathBuf,
        script: PathBuf,
        outer: PathBuf,
    },
    /// A file that makes pages would give them new addresses, or lose redirects they have, with no redirect from
    /// those, which `mv` can't add: `prev` and `url` are one of them, before and after, and `reason` why.
    #[error(
        "`{}` makes pages whose addresses the move changes, such as `{prev}` to `{url}`, with no redirect from them: \
         {reason}",
        slashed(file)
    )]
    Unredirected {
        file: PathBuf,
        prev: String,
        url: String,
        reason: String,
    },
    /// A moved `generate` file whose `generate.prev_address` `mv` can't write into: `patterns` to add to it, and
    /// `replaced`, each pattern it has that must become another, as (as it is, as it becomes).
    #[error(
        "`{}` can't take the previous address {} {}: {reason}; {} by hand and run `mv` again",
        slashed(file),
        if patterns.len() + replaced.len() == 1 { "pattern" } else { "patterns" },
        patterns.iter().chain(replaced.iter().map(|(_, new)| new)).map(|p| format!("`{p}`")).collect::<Vec<_>>().join(", "),
        prev_patterns_fix(patterns, replaced)
    )]
    PrevPatterns {
        file: PathBuf,
        patterns: Vec<String>,
        replaced: Vec<(String, String)>,
        reason: String,
    },
    /// A `generate` file would no longer make the pages it makes at each of `prev`.
    #[error(
        "`{}` would no longer make its {} at {} after the move, so {} would break; move it by hand and accept \
         that {} break{}",
        slashed(file),
        if prev.len() == 1 { "page" } else { "pages" },
        and_list(&prev.iter().map(|p| format!("`{p}`")).collect::<Vec<_>>()),
        if prev.len() == 1 { "that address" } else { "those addresses" },
        if prev.len() == 1 { "it" } else { "they" },
        if prev.len() == 1 { "s" } else { "" }
    )]
    LostPage { file: PathBuf, prev: Vec<String> },
    /// A `generate` file over a taxonomy would no longer make the page of each of `terms`, at `prev` in the same
    /// order, as no page would carry the term after the move. Each term is its name, as its pages write it, not its
    /// slug.
    #[error(
        "`{}` would no longer make its {} at {} after the move, as no page would carry the `{taxonomy}` {} {}; keep a \
         page that carries {}, or redirect {} in `static/_redirects`",
        slashed(file),
        if prev.len() == 1 { "page" } else { "pages" },
        and_list(&prev.iter().map(|p| format!("`{p}`")).collect::<Vec<_>>()),
        if terms.len() == 1 { "term" } else { "terms" },
        and_list(&terms.iter().map(|t| format!("\"{t}\"")).collect::<Vec<_>>()),
        if terms.len() == 1 { "it" } else { "each" },
        if prev.len() == 1 { "that address" } else { "those addresses" }
    )]
    LostTermPage {
        file: PathBuf,
        taxonomy: String,
        terms: Vec<String>,
        prev: Vec<String>,
    },
    /// A file that pairs `generate` with `paginate`, which the move would take elsewhere: `mv` doesn't yet work out
    /// where each item's numbered pages go, so it moves no such file.
    #[error(
        "`{}` pairs `generate` with `paginate`, which `mv` can't move yet; move it by hand, adding its previous \
         address pattern to `generate.prev_address`",
        slashed(file)
    )]
    Paired { file: PathBuf },
}

/// Why `mv` can't keep a page's address when it moves a file that makes pages, or a file another file's pages
/// depend on.
const MOVE_BY_HAND: &str = "move it by hand and accept that the previous addresses break";

/// What the author writes into `generate.prev_address` by hand when `mv` can't: `added` appended, and each of
/// `replaced` (as it is, as it becomes) written in place of the pattern it is now.
fn prev_patterns_fix(added: &[String], replaced: &[(String, String)]) -> String {
    let them = if added.len() == 1 { "it" } else { "them" };
    if replaced.is_empty() {
        return format!("add {them} to `generate.prev_address`");
    }
    let mut steps: Vec<String> = replaced
        .iter()
        .map(|(prev, new)| format!("replace `{prev}` with `{new}`"))
        .collect();
    if !added.is_empty() {
        let added: Vec<String> = added.iter().map(|p| format!("`{p}`")).collect();
        steps.push(format!("add {}", and_list(&added)));
    }
    format!("in `generate.prev_address`, {}", and_list(&steps))
}

/// `items` as a list in a sentence: `a`, `a and b`, or `a, b, and c`.
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [a, b] => format!("{a} and {b}"),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
    }
}

fn exists_message(from: &Path, path: &Path, existing: &Path) -> String {
    let there = match existing == path {
        true => format!("`{}`, which exists", slashed(path)),
        false => format!("`{}`, where `{}` exists", slashed(path), slashed(existing)),
    };
    match from.as_os_str().is_empty() {
        true => format!("a moved page's sidecar would be {there}"),
        false => format!("`{}` can't move to {there}", slashed(from)),
    }
}

/// The message for a collection that scripts read by `name`, which the move renames to `new` or removes.
fn read_by(name: &str, new: Option<&str>, files: &[(PathBuf, usize)]) -> String {
    let at: Vec<String> = files
        .iter()
        .map(|(f, line)| format!("{}:{line}", slashed(f)))
        .collect();
    let entry = config::dotted(&["collections", name]);
    match new {
        Some(new) => format!(
            "the collection `{name}` would be named `{new}` after the move, but scripts read it by name, at {}; give \
             `[{entry}]` the line `name = \"{name}\"` first, so it keeps its name",
            at.join(", ")
        ),
        None => format!(
            "the collection `{name}` would be gone after the move, but scripts read it by name, at {}; change them by \
             hand and run `mv` again",
            at.join(", ")
        ),
    }
}

/// Something worth checking after a move that doesn't stop it. Paths are relative to the site root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub file: PathBuf,
    pub line: usize,
    pub text: String,
}

/// A move worked out in full: what is renamed, every edit (link destinations and added aliases), the aliases each
/// moved page gets, notes, and every problem. With any problem, the plan must not be applied.
#[derive(Debug, Default)]
pub struct MovePlan {
    /// (from, to), relative to the root; renaming a folder carries everything in it.
    pub renames: Vec<(PathBuf, PathBuf)>,
    pub edits: Vec<Edit>,
    /// Each moved page that gets aliases, by its path after the move, with the aliases added.
    pub aliases: Vec<(PathBuf, Vec<String>)>,
    /// Each moved `generate` file that gets previous address patterns, by its path after the move, with the patterns
    /// added to its `generate.prev_address`.
    pub prev_patterns: Vec<(PathBuf, Vec<String>)>,
    /// Each moved `generate` file whose `generate.prev_address` has patterns written again in their frozen form, by
    /// its path after the move, with each pattern as it was and as it becomes.
    pub replaced_patterns: Vec<(PathBuf, Vec<(String, String)>)>,
    pub notes: Vec<Note>,
    pub problems: Vec<MoveProblem>,
    /// A hash of each edited file as it was planned, so `apply` refuses one that changed since.
    planned: Vec<(PathBuf, u64)>,
}

fn text_hash(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// `path` with `/` between its parts. Only on Windows is `\\` a separator; elsewhere it's part of a name.
fn slashed(path: &Path) -> String {
    #[cfg(windows)]
    return path.to_string_lossy().replace('\\', "/");
    #[cfg(not(windows))]
    path.to_string_lossy().into_owned()
}

/// The two top folders a move works in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Top {
    Content,
    Static,
}

/// `path` as plain names under content/ or static/, or `None` when it climbs, is absolute, or names neither.
fn top_of(path: &Path) -> Option<(Top, PathBuf)> {
    let mut names = Vec::new();
    for c in path.components() {
        match c {
            Component::Normal(name) => names.push(name),
            Component::CurDir => {}
            _ => return None,
        }
    }
    let top = match names.first()?.to_str()? {
        "content" => Top::Content,
        "static" => Top::Static,
        _ => return None,
    };
    Some((top, names.iter().collect()))
}

/// Every page, template, static file and content asset a move takes elsewhere, and every problem with it. A problem
/// anywhere leaves the list to be ignored; it is still filled as far as it can be, so each problem shows at once.
pub fn moved(site: &Site, req: &MoveRequest) -> (Vec<Moved>, Vec<MoveProblem>) {
    let mut problems: Vec<MoveProblem> = Vec::new();
    let out = plan_moves(site, req, &mut problems);
    problems.extend(
        site.load_errors
            .iter()
            .filter(|e| !made_pages_error(site, e))
            .cloned()
            .map(MoveProblem::LoadError),
    );
    (out, problems)
}

/// Each file the move would take that pairs `generate` with `paginate`, relative to the root, in the site's order.
fn paired_files(site: &Site, req: &MoveRequest) -> Vec<PathBuf> {
    let Some((_, from)) = top_of(&req.from) else {
        return Vec::new();
    };
    let root = site.root.as_path();
    site.pages
        .iter()
        .filter(|p| p.generator.is_some() && p.paginate.is_some())
        .map(|p| p.source.strip_prefix(root).unwrap_or(&p.source))
        .filter(|rel| rel.starts_with(&from))
        .map(Path::to_path_buf)
        .collect()
}

/// Whether `e`, one of the site's load errors, came from making the pages of a `generate` or `paginate` file that
/// loaded, such as an item with no title. The file itself is read, so `mv` sees every link in it, and only such
/// errors the move brings stop it.
fn made_pages_error(site: &Site, e: &Error) -> bool {
    matches!(e.kind, ErrorKind::Generate(_) | ErrorKind::Paginate(_))
        && site
            .pages
            .iter()
            .any(|p| p.source == e.path && (p.generator.is_some() || p.paginate.is_some()))
}

fn plan_moves(site: &Site, req: &MoveRequest, problems: &mut Vec<MoveProblem>) -> Vec<Moved> {
    let root = site.root.as_path();
    let from_top = top_of(&req.from);
    let to_top = top_of(&req.to);
    let (Some((from_side, from)), Some((to_side, to))) = (from_top.clone(), to_top.clone()) else {
        for (path, top) in [(&req.from, &from_top), (&req.to, &to_top)] {
            if top.is_none() {
                problems.push(MoveProblem::Outside { path: path.clone() });
            }
        }
        if let Some((_, from)) = from_top {
            fixed_names(&[&from], problems);
        }
        return Vec::new();
    };
    let from_abs = root.join(&from);
    let meta = fs::symlink_metadata(&from_abs).ok();
    let is_dir = meta.as_ref().is_some_and(fs::Metadata::is_dir);
    match &meta {
        None => problems.push(MoveProblem::NoSource { path: from.clone() }),
        Some(_) if from.components().count() < 2 => {
            problems.push(MoveProblem::NotMovable { path: from.clone() });
        }
        Some(_) => {}
    }
    if from_side != to_side {
        problems.push(MoveProblem::Across {
            from: from.clone(),
            to: to.clone(),
        });
    }
    let dest = destination(site, req).unwrap_or_else(|| to.clone());
    match from == dest {
        true => fixed_names(&[&from], problems),
        false => fixed_names(&[&from, &dest], problems),
    }
    // A config file names what it includes by path, and `mv` doesn't rewrite config files.
    for file in &config_files(site) {
        let rel = file.strip_prefix(root).unwrap_or(file);
        if rel.starts_with(&from) {
            problems.push(MoveProblem::ConfigFile {
                path: rel.to_path_buf(),
            });
        }
    }
    // The build never reads an ignored path, so nothing moves from or to one.
    for path in [&from, &dest] {
        if let Some(glob) = site.config.ignore.ignores(path)
            && !problems
                .iter()
                .any(|p| matches!(p, MoveProblem::Ignored { path: seen, .. } if seen == path))
        {
            problems.push(MoveProblem::Ignored {
                path: path.clone(),
                glob: glob.to_string(),
            });
        }
    }
    // Compared as macOS and Windows see names, so `docs` can't move into `Docs/inner` either.
    let (from_key, dest_key) = (output_key(&from), output_key(&dest));
    let (from_key, dest_key) = (Path::new(from_key.as_ref()), Path::new(dest_key.as_ref()));
    if is_dir && dest_key != from_key && dest_key.starts_with(from_key) {
        problems.push(MoveProblem::IntoItself {
            from: from.clone(),
            to: dest.clone(),
        });
    }
    let Some(meta) = meta else {
        return Vec::new();
    };
    if from_side != to_side || from.components().count() < 2 {
        return Vec::new();
    }
    // The same path, or the same file reached through a folder typed in another case.
    if dest == from || (same_path(&dest, &from) && dest.file_name() == from.file_name()) {
        problems.push(MoveProblem::SamePlace { path: from });
        return Vec::new();
    }
    // Each folder above the destination must be a folder, and not a link to one.
    for above in dest
        .ancestors()
        .skip(1)
        .filter(|a| a.components().count() > 1)
    {
        match fs::symlink_metadata(root.join(above)) {
            Ok(m) if m.file_type().is_symlink() => {
                problems.push(MoveProblem::Symlink {
                    path: above.to_path_buf(),
                });
            }
            Ok(m) if !m.is_dir() => problems.push(MoveProblem::ParentIsAFile {
                path: dest.clone(),
                file: above.to_path_buf(),
            }),
            _ => {}
        }
    }
    if meta.file_type().is_symlink() {
        problems.push(MoveProblem::Symlink { path: from.clone() });
    } else if is_dir {
        for entry in walkdir::WalkDir::new(&from_abs).sort_by_file_name() {
            match entry {
                Ok(e) if e.path_is_symlink() => problems.push(MoveProblem::Symlink {
                    path: e
                        .path()
                        .strip_prefix(root)
                        .unwrap_or(e.path())
                        .to_path_buf(),
                }),
                Ok(_) => {}
                Err(e) => {
                    let path = e.path().unwrap_or(&from_abs).to_path_buf();
                    problems.push(MoveProblem::Unreadable(Error::new(
                        path,
                        std::io::Error::from(e),
                    )));
                }
            }
        }
    }
    if let Some(problem) = other_device(root, &from, &dest) {
        problems.push(problem);
    }

    let files: Vec<PathBuf> = match is_dir {
        true => walkdir::WalkDir::new(&from_abs)
            .sort_by_file_name()
            .into_iter()
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_file())
            .map(|e| e.into_path())
            .collect(),
        false => vec![from_abs.clone()],
    };
    let dirs = dirs_after(site, from_side, is_dir, &from, &dest);
    // A file's own page stands for the file: the pages made from it are made again from it where it goes.
    let by_source: HashMap<&Path, &Page> = site
        .pages
        .iter()
        .filter(|p| !p.is_derived())
        .map(|p| (p.source.as_path(), p))
        .collect();
    let mut out = Vec::new();
    // The destination, and each moving or would-be sidecar's, mustn't exist.
    // (what moves there, the target, and the page a sidecar target is for).
    let mut targets: Vec<(PathBuf, PathBuf, Option<PathBuf>)> =
        vec![(from.clone(), dest.clone(), None)];
    for file in &files {
        let rel_root = file.strip_prefix(root).unwrap_or(file).to_path_buf();
        let rest = rel_root.strip_prefix(&from).unwrap_or(Path::new(""));
        let dest_file = match rest.as_os_str().is_empty() {
            true => dest.clone(),
            false => dest.join(rest),
        };
        // A file inside a moved folder may be ignored where it is or where it goes, which the build would drop or
        // newly read; one already reported through a folder above it isn't reported again.
        if is_dir {
            for path in [&rel_root, &dest_file] {
                let covered = problems.iter().any(|p| {
                    matches!(p, MoveProblem::Ignored { path: seen, .. } if path.starts_with(seen))
                });
                if !covered && let Some(glob) = site.config.ignore.ignores(path) {
                    problems.push(MoveProblem::Ignored {
                        path: path.clone(),
                        glob: glob.to_string(),
                    });
                }
            }
        }
        let what = what_is(site, &by_source, from_side, file);
        if !is_dir
            && let Some(what) = &what
            && changes_kind(site, from_side, what, &rel_root, &dest_file)
        {
            // A content asset alone is no move of its own, whatever its new name.
            if matches!(what, What::File(MovedKind::Asset)) {
                problems.push(MoveProblem::NotMovable {
                    path: rel_root.clone(),
                });
            }
            problems.push(MoveProblem::ChangesKind {
                path: rel_root,
                dest: dest_file,
            });
            continue;
        }
        match what {
            Some(What::Page(page)) => {
                match place_at(site, page, root, &dest_file, from_side, dirs.as_ref()) {
                    Ok(url) => {
                        let sidecar_dest = dest_file.with_extension("rhai");
                        let sidecar = page.sidecar.as_ref().map(|s| {
                            let src = s.strip_prefix(root).unwrap_or(s).to_path_buf();
                            (src, sidecar_dest.clone())
                        });
                        if !is_dir {
                            // A script already there would become this page's sidecar.
                            let src = sidecar.as_ref().map_or_else(PathBuf::new, |s| s.0.clone());
                            targets.push((src, sidecar_dest, Some(dest_file.clone())));
                        }
                        let kind = match page.kind {
                            PageKind::Markdown => MovedKind::Page,
                            PageKind::Template { .. } => MovedKind::Template,
                        };
                        out.push(Moved {
                            kind,
                            source: rel_root,
                            dest: dest_file,
                            prev_url: page.route.url.clone(),
                            url,
                            sidecar,
                        });
                    }
                    Err(errors) => problems.extend(errors.into_iter().map(MoveProblem::NewPlace)),
                }
            }
            // A content asset belongs to the pages beside it, and moves with their folder.
            Some(What::File(MovedKind::Asset)) if !is_dir => {
                problems.push(MoveProblem::NotMovable { path: rel_root });
            }
            Some(What::File(kind)) => {
                let url = |p: &Path| {
                    let under = p.components().skip(1).collect::<PathBuf>();
                    format!("/{}", slashed(&under))
                };
                out.push(Moved {
                    kind,
                    prev_url: url(&rel_root),
                    url: url(&dest_file),
                    source: rel_root,
                    dest: dest_file,
                    sidecar: None,
                });
            }
            // A `_dir.toml`, include or script moves with its folder, and is no page or file of its own.
            None if is_dir => {}
            None => problems.push(MoveProblem::NotMovable { path: rel_root }),
        }
    }
    for (source, target, page) in targets {
        let Some(existing) = existing_like(root, &target, &source) else {
            continue;
        };
        let real = crate::site::real_path(&root.join(&existing));
        let folder_script = site.script_names.iter().any(|(_, t)| t.contains(&real));
        match page {
            Some(page) if folder_script => problems.push(MoveProblem::SidecarOntoScript {
                page,
                script: existing,
            }),
            _ => problems.push(MoveProblem::DestinationExists {
                from: source,
                path: target,
                existing,
            }),
        }
    }
    out
}

/// Whether the file at `source` would be something else to the build at `dest`: skipped by the walk, a script, a
/// stylesheet partial, or a page or template of another type. Both paths are relative to the site root.
fn changes_kind(site: &Site, side: Top, what: &What, source: &Path, dest: &Path) -> bool {
    // Only `md` in lower case is Markdown, as the walk reads it.
    let markdown = |p: &Path| p.extension().is_some_and(|e| e == "md");
    let ext = |p: &Path| p.extension().map(|e| e.to_ascii_lowercase());
    let under = dest.components().skip(1).collect::<PathBuf>();
    let loaded = match side {
        Top::Content => content_walk_loads(&under),
        Top::Static => !is_junk(&under) && !static_sidecar_at(site, dest),
    };
    let same_type = match what {
        What::Page(page) if page.kind == PageKind::Markdown => markdown(dest),
        What::Page(_) => !markdown(dest) && ext(source) == ext(dest),
        // A content asset is a file without front matter, so a `.md` name would make it a page.
        What::File(MovedKind::Asset) => !markdown(dest),
        What::File(_) => true,
    };
    !(loaded && same_type && is_partial_css(source) == is_partial_css(dest))
}

/// Whether `dest` (relative to the root) names the sidecar of a static template, by the same name in any case.
fn static_sidecar_at(site: &Site, dest: &Path) -> bool {
    if !dest
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("rhai"))
    {
        return false;
    }
    let key = output_key(dest);
    site.pages.iter().filter(|p| p.from_static).any(|p| {
        let rel = Path::new("static").join(&p.rel).with_extension("rhai");
        output_key(&rel) == key
    })
}

/// A `FixedName` for each of `paths` that is a page whose address comes from its name.
fn fixed_names(paths: &[&PathBuf], problems: &mut Vec<MoveProblem>) {
    for path in paths {
        if ["content/index.md", "content/404.md"]
            .iter()
            .any(|f| path.as_path() == Path::new(f))
        {
            problems.push(MoveProblem::FixedName {
                path: path.to_path_buf(),
            });
        }
    }
}

enum What<'a> {
    Page(&'a Page),
    File(MovedKind),
}

/// What the file at `file` (absolute) is to the build, or `None` for a file that isn't moved on its own.
fn what_is<'a>(
    site: &Site,
    by_source: &HashMap<&Path, &'a Page>,
    side: Top,
    file: &Path,
) -> Option<What<'a>> {
    if let Some(page) = by_source.get(file) {
        return Some(What::Page(page));
    }
    let (dir, kind) = match side {
        Top::Content => ("content", MovedKind::Asset),
        Top::Static => ("static", MovedKind::Static),
    };
    let top = site.root.join(dir);
    let rel = file.strip_prefix(&top).ok()?;
    let known = match side {
        Top::Content => site.content_assets.iter().any(|(a, _)| a == rel),
        // A static template's sidecar is in the static files, but it is the template's, and moves with it.
        Top::Static => {
            site.static_files.iter().any(|s| s == rel) && !is_static_sidecar(&site.pages, &top, rel)
        }
    };
    known.then_some(What::File(kind))
}

fn load_dirs(site: &Site) -> DirDefaults {
    dirs::load(&site.root, &site.config.ignore).0
}

/// The folder defaults after moving `from` to `dest` (relative to the root), `None` under `static/`.
fn dirs_after(
    site: &Site,
    side: Top,
    is_dir: bool,
    from: &Path,
    dest: &Path,
) -> Option<DirDefaults> {
    let content = |p: &Path| p.strip_prefix("content").unwrap_or(p).to_path_buf();
    match side {
        Top::Content if is_dir => Some(load_dirs(site).moved(&content(from), &content(dest))),
        Top::Content => Some(load_dirs(site)),
        Top::Static => None,
    }
}

/// The URL `page` would have at `dest` (relative to the root), routed as the build routes it.
fn place_at(
    site: &Site,
    page: &Page,
    root: &Path,
    dest: &Path,
    side: Top,
    dirs: Option<&DirDefaults>,
) -> Result<String, Vec<Error>> {
    route_at(site, page, root, dest, side, dirs, &[], None).map(|r| r.placed.route.url)
}

/// `page` routed as the build would route it at `dest` (relative to the root), with `added` appended to its
/// `aliases`, and with `prev_patterns`, when given, as its `generate.prev_address`.
#[allow(clippy::too_many_arguments)]
fn route_at(
    site: &Site,
    page: &Page,
    root: &Path,
    dest: &Path,
    side: Top,
    dirs: Option<&DirDefaults>,
    added: &[String],
    prev_patterns: Option<&[String]>,
) -> Result<Routed, Vec<Error>> {
    let text = fs::read_to_string(&page.source).map_err(|e| vec![Error::new(&page.source, e)])?;
    let mut raw = frontmatter::parse_raw(&text).map_err(|e| vec![Error::new(&page.source, e)])?;
    raw.value.remove(bindings::KEY);
    if let Some(patterns) = prev_patterns
        && let Some(serde_json::Value::Object(generate)) = raw.value.get_mut("generate")
    {
        let list = patterns.iter().cloned().map(serde_json::Value::String);
        generate.insert(
            "prev_address".into(),
            serde_json::Value::Array(list.collect()),
        );
    }
    if !added.is_empty() {
        let mut aliases = match raw.value.remove("aliases") {
            Some(serde_json::Value::Array(items)) => items,
            _ => Vec::new(),
        };
        aliases.extend(added.iter().cloned().map(serde_json::Value::String));
        raw.value
            .insert("aliases".into(), serde_json::Value::Array(aliases));
    }
    let top = match side {
        Top::Content => "content",
        Top::Static => "static",
    };
    let rel = dest.strip_prefix(top).unwrap_or(dest);
    let path = root.join(dest);
    let dirs = dirs.filter(|_| !page.from_static);
    match route_page(
        page.kind,
        &path,
        rel,
        &raw.value,
        dirs,
        crate::site::Routing::of(&site.config),
    ) {
        Ok(routed) => Ok(routed),
        Err(RouteFailure::FrontMatter(mut errors, mut generate)) => {
            errors.append(&mut generate);
            Err(errors)
        }
        Err(RouteFailure::Place(errors)) => Err(errors),
    }
}

/// Whether two root-relative paths name the same file on macOS or Windows.
fn same_path(a: &Path, b: &Path) -> bool {
    output_key(a) == output_key(b)
}

/// The file or folder already at `target` as macOS or Windows would see it, other than `source` itself (a rename that
/// changes only case is allowed).
fn existing_like(root: &Path, target: &Path, source: &Path) -> Option<PathBuf> {
    let parent = target.parent()?;
    let name = target.file_name()?;
    let key = output_key(Path::new(name)).into_owned();
    let entries = fs::read_dir(root.join(parent)).ok()?;
    let mut names: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| parent.join(e.file_name()))
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| output_key(Path::new(n)) == key)
        })
        // The source itself, also when the destination names its folder in another case.
        .filter(|p| {
            p != source
                && !(p.file_name() == source.file_name()
                    && p.parent().map(output_key) == source.parent().map(output_key))
        })
        .collect();
    names.sort();
    names.into_iter().next()
}

#[cfg(unix)]
fn other_device(root: &Path, from: &Path, dest: &Path) -> Option<MoveProblem> {
    use std::os::unix::fs::MetadataExt;
    let device = |p: &Path| fs::metadata(p).ok().map(|m| m.dev());
    let from_dev = device(&root.join(from))?;
    // The nearest folder that exists above the destination is where the rename lands.
    let to_dev = root.join(dest).ancestors().skip(1).find_map(device)?;
    (from_dev != to_dev).then(|| MoveProblem::OtherDevice {
        from: from.to_path_buf(),
        to: dest.to_path_buf(),
    })
}

#[cfg(not(unix))]
fn other_device(_root: &Path, _from: &Path, _dest: &Path) -> Option<MoveProblem> {
    None
}

/// Where a move puts `req.from`: into `req.to` when that is an existing folder (as `mv(1)` does, unless it is the
/// source itself in another case), otherwise at `req.to`. `None` when either isn't under content/ or static/.
pub fn destination(site: &Site, req: &MoveRequest) -> Option<PathBuf> {
    let (_, from) = top_of(&req.from)?;
    let (_, to) = top_of(&req.to)?;
    let into = site.root.join(&to).is_dir() && !same_path(&to, &from);
    Some(match (into, from.file_name()) {
        (true, Some(name)) => to.join(name),
        _ => to,
    })
}

/// One change to a file's text: `range` is in the file as it is now, at `source`, and `file` is where the file is
/// after the move. Both paths are relative to the site root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub file: PathBuf,
    pub source: PathBuf,
    pub range: Range<usize>,
    pub text: String,
}

/// The segments of a `/`-separated path, without empty ones and `.`, with `..` applied to `base`; `None` when `..`
/// climbs above it.
fn joined(base: &[String], path: &str) -> Option<Vec<String>> {
    let mut parts = base.to_vec();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            p => parts.push(p.to_string()),
        }
    }
    Some(parts)
}

/// The relative path from the folder `from` to `to`, both as segments.
fn relative(from: &[String], to: &[String]) -> String {
    let common = from.iter().zip(to).take_while(|(a, b)| a == b).count();
    let mut parts: Vec<&str> = vec![".."; from.len() - common];
    parts.extend(to[common..].iter().map(String::as_str));
    parts.join("/")
}

fn segments(path: &Path) -> Vec<String> {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect()
}

/// The folder a page's links are relative to, from its site-relative URL.
fn url_dir(url: &str) -> Vec<String> {
    let dir = &url[..url.rfind('/').map_or(0, |i| i + 1)];
    joined(&[], dir).unwrap_or_default()
}

/// `new` (a decoded path) as a destination: each segment keeps the bytes it was written with in `written` when its
/// decoded name is unchanged, and new names are percent-encoded. In an HTML value (`html`), a written segment is read
/// with its entities decoded.
fn write_path(written: &str, reusable: bool, html: bool, new: &str) -> String {
    let kept: HashMap<String, &str> = match reusable {
        true => written
            .split('/')
            .map(|w| match html {
                true => (links::percent_decode(&splice::unescape(w)), w),
                false => (links::percent_decode(w), w),
            })
            .collect(),
        false => HashMap::new(),
    };
    new.split('/')
        .map(|seg| match kept.get(seg) {
            Some(w) => (*w).to_string(),
            None => percent_encode(seg),
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// `path` (absolute, decoded) with `.` and `..` applied, never above `/`, ending in `/` when it names a folder, as the
/// link checker reads it.
fn normalized(path: &str) -> String {
    let mut segments: Vec<&str> = Vec::new();
    let mut is_dir = path.ends_with('/');
    for segment in path.split('/') {
        match segment {
            "" => {}
            "." => is_dir = true,
            ".." => {
                segments.pop();
                is_dir = true;
            }
            other => {
                segments.push(other);
                is_dir = path.ends_with('/');
            }
        }
    }
    let mut out = format!("/{}", segments.join("/"));
    if is_dir && !out.ends_with('/') {
        out.push('/');
    }
    out
}

/// What the site path `url` (normalized) reaches in `found`, in each form the link checker accepts: the URL itself, its
/// `index.html`, or its `.html`. Gives the URL the same form reaches afterwards.
fn find_form(url: &str, found: impl Fn(&str) -> Option<String>) -> Option<String> {
    let forms: &[&str] = match url.ends_with('/') {
        true => &["", "index.html"],
        false => &["", ".html", "/index.html"],
    };
    forms.iter().find_map(|suffix| {
        let to = found(&format!("{url}{suffix}"))?;
        Some(to.strip_suffix(suffix).map_or(to.clone(), str::to_string))
    })
}

/// The relative path from the folder `from` to the site path `to`, keeping its trailing `/`.
fn relative_url(from: &[String], to: &str) -> String {
    let segs = joined(&[], to).unwrap_or_default();
    let mut rel = relative(from, &segs);
    if to.ends_with('/') && !segs.is_empty() {
        rel.push('/');
    }
    if rel.is_empty() { "./".into() } else { rel }
}

/// The base path of `base_url` under every config the site has: `reuben.toml` and each `reuben.<env>.toml`, longest
/// first, so `/repo/` is tried before `/`.
fn base_paths(site: &Site) -> Vec<String> {
    let mut bases = vec![check::base_path(&site.config.base_url)];
    for env in env_names(site) {
        if let Ok(config) = config::load(&site.root, &[env]) {
            bases.push(check::base_path(&config.base_url));
        }
    }
    bases.push("/".into());
    bases.sort_by_key(|b| std::cmp::Reverse(b.len()));
    bases.dedup();
    bases
}

/// The `<name>` of each `reuben.<name>.toml` at the site's top.
fn env_names(site: &Site) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(&site.root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let env = name.strip_prefix("reuben.")?.strip_suffix(".toml")?;
            Some(env.to_string())
        })
        .collect();
    names.sort();
    names
}

/// Every config file a build reads, with or without an environment: `reuben.toml`'s and each environment's
/// includes. An environment that fails to load still names the files it read.
fn config_files(site: &Site) -> Vec<PathBuf> {
    let mut files = site.config.files.clone();
    for env in env_names(site) {
        for file in config::load_traced(&site.root, &[env], false).1.files {
            if !files.contains(&file) {
                files.push(file);
            }
        }
    }
    files
}

/// Every config the site has: the one without an environment, then each environment's that loads.
fn configs(site: &Site) -> Vec<config::Config> {
    let mut out = vec![site.config.clone()];
    out.extend(
        env_names(site)
            .into_iter()
            .filter_map(|env| config::load(&site.root, &[env]).ok()),
    );
    out
}

/// Each config file, relative to the root, with the dotted key its own top level is read at in the config: empty
/// for `reuben.toml`, an environment's file and the files their `include` globs match, and the key an include table
/// mounts a file at otherwise.
fn config_mounts(site: &Site, configs: &[config::Config]) -> Vec<(PathBuf, String)> {
    let root = site.root.as_path();
    let rel = |p: &Path| p.strip_prefix(root).unwrap_or(p).to_path_buf();
    let mut out: Vec<(PathBuf, String)> = Vec::new();
    let mut push = |file: PathBuf, mount: String| {
        if !out.contains(&(file.clone(), mount.clone())) {
            out.push((file, mount));
        }
    };
    push(PathBuf::from("reuben.toml"), String::new());
    for env in env_names(site) {
        push(PathBuf::from(format!("reuben.{env}.toml")), String::new());
    }
    for config in configs {
        for (key, file) in &config.sources {
            let mount = match config.source_paths.get(key) {
                None => Some(""),
                Some(in_file) => key
                    .strip_suffix(in_file.as_str())
                    .and_then(|m| m.strip_suffix('.')),
            };
            if let Some(mount) = mount {
                push(rel(file), mount.to_string());
            }
        }
    }
    out
}

/// The path of `parts`, a key in the config, inside a file read at `mount`; `None` when the file can't hold it.
fn in_mount(mount: &str, parts: &[&str]) -> Option<Vec<String>> {
    (0..=parts.len())
        .find(|&n| parts[..n].join(".") == mount)
        .map(|n| parts[n..].iter().map(|p| p.to_string()).collect())
}

/// What a move does to `[collections]`.
struct CollectionPlan {
    edits: Vec<Edit>,
    problems: Vec<MoveProblem>,
    /// The config as the build reads it after the move, with only the changes the edits make.
    config: config::Config,
    /// The key of a moved top folder's collection, and the one it takes.
    renamed: Option<(String, String)>,
    /// The key of a moved top folder's collection that can't be renamed, which a problem already names.
    rename_failed: Option<String>,
    /// A note for each entry the move removes.
    notes: Vec<Note>,
}

/// The edits that keep `[collections]` naming the folders a move takes elsewhere, in whichever config file sets
/// them: each `folders` and `exclude` entry at or under `from`, and the key of a moved top folder's entry. `from` and
/// `dest` are relative to the root, and the move is of a folder when `is_dir`.
fn collection_edits(site: &Site, from: &Path, dest: &Path, is_dir: bool) -> CollectionPlan {
    let root = site.root.as_path();
    let mut out = CollectionPlan {
        edits: Vec::new(),
        problems: Vec::new(),
        config: site.config.clone(),
        renamed: None,
        rename_failed: None,
        notes: Vec::new(),
    };
    let (Ok(from_c), Ok(dest_c)) = (from.strip_prefix("content"), dest.strip_prefix("content"))
    else {
        return out;
    };
    if !is_dir {
        return out;
    }
    // A value naming the moved folder or a folder inside it, rewritten, keeping a leading `./` and a trailing `/`.
    let rewrite = |value: &str| -> Option<String> {
        let path = crate::collections::content_path(value).ok()?;
        let rest = path.strip_prefix(from_c).ok()?;
        let mut new = match rest.as_os_str().is_empty() {
            true => slashed(dest_c),
            false => slashed(&dest_c.join(rest)),
        };
        if value.starts_with("./") {
            new.insert_str(0, "./");
        }
        if value.ends_with('/') {
            new.push('/');
        }
        (new != value).then_some(new)
    };
    let top = |p: &Path| (p.components().count() == 1).then(|| p.to_string_lossy().into_owned());
    let rename = top(from_c).zip(top(dest_c)).filter(|(a, b)| a != b);
    let configs = configs(site);
    let mut keys: Vec<&String> = configs.iter().flat_map(|c| c.collections.keys()).collect();
    keys.sort();
    keys.dedup();
    // Each (file, key, field, value) an edit rewrites or removes.
    let mut placed: HashSet<(PathBuf, String, &str, String)> = HashSet::new();
    let mut key_renamed = false;
    let mut key_failed = false;
    let rel = |p: &Path| p.strip_prefix(root).unwrap_or(p).to_path_buf();
    // Renamed onto a key some config already sets up, the two entries would merge into one collection.
    if let Some((prev, new)) = &rename
        && let Some(config) = configs.iter().find(|c| c.collections.contains_key(new))
        && let Some(with) = configs.iter().find(|c| c.collections.contains_key(prev))
    {
        key_failed = true;
        let taken = rel(&config.blame(root, &format!("collections.{new}")));
        out.problems.push(MoveProblem::CollectionKey {
            file: rel(&with.blame(root, &format!("collections.{prev}"))),
            key: config::dotted(&["collections", prev]),
            reason: format!(
                "`{}` is set up already, in `{}`, and the two would merge",
                config::dotted(&["collections", new]),
                slashed(&taken)
            ),
        });
    }
    let key_after = |key: &str| match &rename {
        Some((prev, new)) if prev == key => new.clone(),
        _ => key.to_string(),
    };
    // Each (file, key, field, value) that would name the wrong folder once rewritten, so it goes, with why: an
    // `exclude` entry outside every folder of its collection, or a `folders` entry inside another one.
    let mut dropped: HashMap<(PathBuf, String, &str, String), String> = HashMap::new();
    for config in &configs {
        for (key, entry) in &config.collections {
            let folder =
                |v: &str| crate::collections::content_path(&rewrite(v).unwrap_or(v.into())).ok();
            let folders_after: Vec<PathBuf> = match &entry.folders {
                Some(list) => list.iter().filter_map(|v| folder(v)).collect(),
                None => vec![PathBuf::from(key_after(key))],
            };
            let lists = [
                ("folders", entry.folders.as_deref().unwrap_or_default()),
                ("exclude", entry.exclude.as_slice()),
            ];
            for (field, values) in lists {
                let file = rel(&config.blame(root, &format!("collections.{key}.{field}")));
                for v in values {
                    let (Some(new), Some(after)) = (rewrite(v), folder(v)) else {
                        continue;
                    };
                    let why = match field {
                        "exclude" if !folders_after.iter().any(|f| after.starts_with(f)) => {
                            format!("`{new}` is outside every folder of `{key}`")
                        }
                        "folders" => match folders_after
                            .iter()
                            .find(|f| **f != after && after.starts_with(f))
                        {
                            Some(outer) => format!(
                                "`{new}` is inside `{}`, which `{key}` spans already",
                                slashed(outer)
                            ),
                            None => continue,
                        },
                        _ => continue,
                    };
                    dropped.insert(
                        (file.clone(), key.clone(), field, v.clone()),
                        format!("`{v}` leaves `{field}` of `{key}`, since {why}"),
                    );
                }
            }
        }
    }
    for (file, mount) in config_mounts(site, &configs) {
        let Ok(text) = fs::read_to_string(root.join(&file)) else {
            continue;
        };
        let mut changes: Vec<(Vec<String>, usize, String)> = Vec::new();
        let mut removals: Vec<(Vec<String>, usize)> = Vec::new();
        let mut notes: Vec<(usize, String)> = Vec::new();
        for key in &keys {
            for field in ["folders", "exclude"] {
                let Some(path) = in_mount(&mount, &["collections", key, field]) else {
                    continue;
                };
                let refs: Vec<&str> = path.iter().map(String::as_str).collect();
                let Some(items) = crate::tomledit::strings_at(&text, &refs) else {
                    continue;
                };
                for (i, item) in items.iter().enumerate() {
                    let Some(value) = item else {
                        continue;
                    };
                    let Some(new) = rewrite(value) else {
                        continue;
                    };
                    let at = (file.clone(), (*key).clone(), field, value.clone());
                    match dropped.get(&at) {
                        Some(note) => {
                            let line = crate::tomledit::item_line(&text, &path, i).unwrap_or(1);
                            removals.push((path.clone(), i));
                            notes.push((line, note.clone()));
                        }
                        None => changes.push((path.clone(), i, new)),
                    }
                    placed.insert(at);
                }
            }
        }
        let after = renamed(&[(from.to_path_buf(), dest.to_path_buf())], &file);
        let mut push = |range: Range<usize>, text: String| {
            out.edits.push(Edit {
                file: after.clone(),
                source: file.clone(),
                range,
                text,
            });
        };
        if !changes.is_empty() || !removals.is_empty() {
            match crate::tomledit::edit_lists(&text, &changes, &removals) {
                Ok(edits) => {
                    // A removal's note is on the line the item was on.
                    for (line, text) in &notes {
                        out.notes.push(Note {
                            file: after.clone(),
                            line: *line,
                            text: text.clone(),
                        });
                    }
                    edits.into_iter().for_each(|(r, t)| push(r, t));
                }
                Err(reason) => {
                    let first = changes.first().map_or(&removals[0].0, |c| &c.0);
                    let parts: Vec<&str> = first.iter().map(String::as_str).collect();
                    out.problems.push(MoveProblem::ConfigValue {
                        file: file.clone(),
                        key: config::dotted(&parts),
                        reason,
                    });
                }
            }
        }
        if let Some((prev, new)) = &rename
            && !key_failed
            && let Some(path) = in_mount(&mount, &["collections", prev])
            && !path.is_empty()
        {
            let refs: Vec<&str> = path.iter().map(String::as_str).collect();
            if crate::tomledit::is_set(&text, &refs) {
                match crate::tomledit::rename_table(&text, &refs, new) {
                    Ok(edits) => {
                        key_renamed = true;
                        edits.into_iter().for_each(|(r, t)| push(r, t));
                    }
                    Err(reason) => {
                        key_failed = true;
                        out.problems.push(MoveProblem::CollectionKey {
                            file: file.clone(),
                            key: config::dotted(&refs),
                            reason,
                        });
                    }
                }
            }
        }
    }
    // A value that needs rewriting and isn't written where `mv` can reach it, such as one a list's include supplies.
    let mut found: Vec<(PathBuf, String)> = Vec::new();
    for config in &configs {
        for (key, entry) in &config.collections {
            let lists = [
                ("folders", entry.folders.as_deref().unwrap_or_default()),
                ("exclude", entry.exclude.as_slice()),
            ];
            for (field, values) in lists {
                let file = rel(&config.blame(root, &format!("collections.{key}.{field}")));
                let missed = values.iter().any(|v| {
                    rewrite(v).is_some()
                        && !placed.contains(&(file.clone(), key.clone(), field, v.clone()))
                });
                let shown = config.shown(&["collections", key, field]);
                if missed && !found.contains(&(file.clone(), shown.clone())) {
                    found.push((file, shown));
                }
            }
        }
    }
    out.problems.extend(
        found
            .into_iter()
            .map(|(file, key)| MoveProblem::ConfigValue {
                file,
                key,
                reason: "it isn't written in the list, such as an item an include supplies".into(),
            }),
    );
    if let Some((prev, _)) = &rename
        && !key_renamed
        && !key_failed
        && configs.iter().any(|c| c.collections.contains_key(prev))
    {
        let at = format!("collections.{prev}");
        let file = site.config.blame(root, &at);
        out.problems.push(MoveProblem::CollectionKey {
            file: file.strip_prefix(root).unwrap_or(&file).to_path_buf(),
            key: config::dotted(&["collections", prev]),
            reason: "it isn't written where `mv` can rename it".into(),
        });
    }
    // The config after the move, as the edits leave it.
    let config_now = &site.config;
    for (key, entry) in out.config.collections.iter_mut() {
        // Each value as the edits leave it, or `None` when it goes.
        let moved = |field: &str, v: &String| -> Option<String> {
            let file = rel(&config_now.blame(root, &format!("collections.{key}.{field}")));
            let at = (file, key.clone(), field, v.clone());
            match (placed.contains(&at), rewrite(v)) {
                (true, Some(_)) if dropped.contains_key(&at) => None,
                (true, Some(new)) => Some(new),
                _ => Some(v.clone()),
            }
        };
        if let Some(list) = &mut entry.folders {
            *list = list.iter().filter_map(|v| moved("folders", v)).collect();
        }
        entry.exclude = entry
            .exclude
            .iter()
            .filter_map(|v| moved("exclude", v))
            .collect();
    }
    if let Some((prev, new)) = rename {
        match key_failed {
            true => out.rename_failed = Some(prev),
            false => {
                if key_renamed && let Some(entry) = out.config.collections.remove(&prev) {
                    out.config.collections.insert(new.clone(), entry);
                }
                out.renamed = Some((prev, new));
            }
        }
    }
    out
}

/// The edits that keep each `_dir.toml`'s `scripts` naming the same files once `renames` are made: an entry whose
/// file or `_dir.toml` moves, so it would lead elsewhere, is written again from the `_dir.toml`'s new folder.
fn script_edits(site: &Site, renames: &[(PathBuf, PathBuf)]) -> (Vec<Edit>, Vec<MoveProblem>) {
    let root = site.root.as_path();
    let (mut edits, mut problems) = (Vec::new(), Vec::new());
    for (_, values, source) in load_dirs(site).files() {
        let Some(serde_json::Value::Array(items)) = values.get(dirs::SCRIPTS_KEY) else {
            continue;
        };
        let file = source.strip_prefix(root).unwrap_or(source).to_path_buf();
        let dir = file.parent().unwrap_or(Path::new(""));
        let dir_after = renamed(renames, dir);
        let mut changes = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let Some(entry) = item.as_str() else {
                continue;
            };
            let Some(target) = norm(&dir.join(entry)) else {
                continue;
            };
            let target_after = renamed(renames, &target);
            if norm(&dir_after.join(entry)).as_ref() == Some(&target_after) {
                continue;
            }
            let new = relative(&segments(&dir_after), &segments(&target_after));
            changes.push((vec![dirs::SCRIPTS_KEY.to_string()], i, new));
        }
        if changes.is_empty() {
            continue;
        }
        let Ok(text) = fs::read_to_string(source) else {
            continue;
        };
        match crate::tomledit::replace_strings(&text, &changes) {
            Ok(found) => edits.extend(found.into_iter().map(|(range, text)| Edit {
                file: renamed(renames, &file),
                source: file.clone(),
                range,
                text,
            })),
            Err(reason) => problems.push(MoveProblem::ConfigValue {
                file,
                key: dirs::SCRIPTS_KEY.to_string(),
                reason,
            }),
        }
    }
    (edits, problems)
}

/// Where scripts read the collection `name` by its name, as `collections.<name>` or `collections["<name>"]`: each
/// file, relative to the root, and line, in order.
fn collection_readers(site: &Site, name: &str) -> Vec<(PathBuf, usize)> {
    use rhai::Token;
    let engine = rhai::Engine::new_raw();
    let mut out: Vec<(PathBuf, usize)> = Vec::new();
    for chunk in script_chunks(site) {
        let tokens = crate::script::lexed(&engine, &chunk.code);
        for (i, (token, pos)) in tokens.iter().enumerate() {
            let next = |n: usize| tokens.get(i + n).map(|(t, _)| t);
            // `x.collections` is a field of something else.
            let field = i > 0 && matches!(tokens[i - 1].0, Token::Period | Token::Elvis);
            if !matches!(token, Token::Identifier(id) if id.as_str() == "collections") || field {
                continue;
            }
            let reads = match next(1) {
                Some(Token::Period | Token::Elvis) => {
                    matches!(next(2), Some(Token::Identifier(id)) if id.as_str() == name)
                }
                Some(Token::LeftBracket | Token::QuestionBracket) => {
                    matches!(next(2), Some(Token::StringConstant(s)) if s.as_str() == name)
                        && matches!(next(3), Some(Token::RightBracket))
                }
                _ => false,
            };
            if reads {
                let line = chunk.line + pos.line().unwrap_or(1) - 1;
                if !out.contains(&(chunk.file.clone(), line)) {
                    out.push((chunk.file.clone(), line));
                }
            }
        }
    }
    out.sort();
    out
}

/// Every folder under `content/`, relative to it, ignored ones left out, once `renames` are made, with `made`
/// (relative to the root), the folder a moved file lands in, and those above it.
fn content_dirs_after(
    site: &Site,
    renames: &[(PathBuf, PathBuf)],
    made: Option<&Path>,
) -> std::collections::BTreeSet<PathBuf> {
    let root = site.root.as_path();
    let made = made
        .and_then(|m| m.strip_prefix("content").ok())
        .map(Path::to_path_buf);
    walkdir::WalkDir::new(root.join("content"))
        .min_depth(1)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(site.config.ignore.keeps(root))
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_dir())
        .filter_map(|e| {
            let rel = e.path().strip_prefix(root).ok()?;
            let after = renamed(renames, rel);
            after.strip_prefix("content").ok().map(Path::to_path_buf)
        })
        .chain(made)
        // A folder the move makes, above the one it renames.
        .flat_map(|dir| {
            dir.ancestors()
                .filter(|d| !d.as_os_str().is_empty())
                .map(Path::to_path_buf)
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Every file with links in it that `mv` rewrites, as (path relative to the root, how to read it, its page).
fn link_files(site: &Site) -> Vec<(PathBuf, Shape, Option<&Page>)> {
    let root = site.root.as_path();
    let rel = |p: &Path| p.strip_prefix(root).unwrap_or(p).to_path_buf();
    let mut files: Vec<(PathBuf, Shape, Option<&Page>)> = site
        .pages
        .iter()
        .map(|p| {
            let shape = match p.kind {
                PageKind::Markdown => Shape::Page,
                PageKind::Template { .. } => Shape::Template,
            };
            (rel(&p.source), shape, Some(p))
        })
        .collect();
    let walk = |dir: &str| {
        walkdir::WalkDir::new(root.join(dir))
            .sort_by_file_name()
            .into_iter()
            .filter_entry(site.config.ignore.keeps(root))
            .filter_map(Result::ok)
            .filter(|e| e.path().is_file())
            .map(|e| rel(e.path()))
            .collect::<Vec<_>>()
    };
    let ext = |p: &Path, e: &str| p.extension().is_some_and(|x| x.eq_ignore_ascii_case(e));
    for path in walk("includes") {
        if ext(&path, "md") {
            files.push((path, Shape::Include, None));
        } else if ext(&path, "html") {
            files.push((path, Shape::Layout, None));
        }
    }
    // `_name.md` under content/ is an include.
    for path in walk("content") {
        if ext(&path, "md")
            && path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with('_'))
        {
            files.push((path, Shape::Include, None));
        }
    }
    for path in walk("layouts") {
        if ext(&path, "html") {
            files.push((path, Shape::Layout, None));
        }
    }
    files
}

/// Every edit that keeps the site's links reaching what `moved` takes elsewhere, and every link that stops the move.
/// `from` and `dest` are the paths the move renames (relative to the root), which carry everything under them.
pub fn link_edits(
    site: &Site,
    moved: &[Moved],
    from: &Path,
    dest: &Path,
) -> (Vec<Edit>, Vec<MoveProblem>) {
    let root = site.root.as_path();
    let from = top_of(from).map_or_else(|| from.to_path_buf(), |t| t.1);
    let dest = top_of(dest).map_or_else(|| dest.to_path_buf(), |t| t.1);
    let after = |p: &Path| -> PathBuf {
        match p.strip_prefix(&from) {
            Ok(rest) if rest.as_os_str().is_empty() => dest.clone(),
            Ok(rest) => dest.join(rest),
            Err(_) => p.to_path_buf(),
        }
    };
    let content = Path::new("content");
    let content_after = |rel: &Path| -> PathBuf {
        let moved = after(&content.join(rel));
        moved
            .strip_prefix(content)
            .map_or(moved.clone(), Path::to_path_buf)
    };
    let math = site.config.markdown.math;
    let pages: HashSet<PathBuf> = site
        .pages
        .iter()
        .filter(|p| p.kind == PageKind::Markdown && !p.from_static)
        .map(|p| p.rel.clone())
        .collect();
    // What links reach by URL: static files, content assets and templates, before and after the move.
    let file_moves: HashMap<String, String> = moved
        .iter()
        .filter(|m| m.kind != MovedKind::Page && m.prev_url != m.url)
        .map(|m| (m.prev_url.clone(), m.url.clone()))
        .collect();
    let mut known: HashSet<String> = site
        .static_files
        .iter()
        .chain(site.content_assets.iter().map(|(a, _)| a))
        .map(|rel| format!("/{}", slashed(rel)))
        .collect();
    known.extend(
        site.pages
            .iter()
            .filter(|p| p.kind != PageKind::Markdown)
            .map(|p| p.route.url.clone()),
    );
    let new_url: HashMap<&Path, &str> = moved
        .iter()
        .map(|m| (m.source.as_path(), m.url.as_str()))
        .collect();
    let pages_move = moved.iter().any(|m| {
        matches!(m.kind, MovedKind::Page | MovedKind::Template) && m.source.starts_with(content)
    });
    let bases = base_paths(site);

    let mut edits = Vec::new();
    let mut problems = Vec::new();
    for (path, shape, page) in link_files(site) {
        let text = match fs::read_to_string(root.join(&path)) {
            Ok(t) => t,
            Err(e) => {
                problems.push(MoveProblem::Unreadable(Error::new(root.join(&path), e)));
                continue;
            }
        };
        let spans = match linkspan::dests(&text, shape, math) {
            Ok(s) => s,
            Err(lost) => {
                problems.extend(lost.into_iter().map(|l| MoveProblem::CantLocate {
                    path: path.clone(),
                    line: l.line,
                }));
                continue;
            }
        };
        let line_of = |at: usize| text[..at].matches('\n').count() + 1;
        // The file's place under content/ before and after, for its relative source links.
        let content_rel = path.strip_prefix(content).ok().map(Path::to_path_buf);
        let markdown = matches!(shape, Shape::Page | Shape::Include);
        let mut changes: Vec<(Range<usize>, String)> = Vec::new();
        for span in &spans {
            if span.kind == DestKind::UnusedReference {
                continue;
            }
            if span.has_block() {
                // A block in a Markdown link, or anywhere in a page that moves, may make a link the move changes.
                let counts = (markdown
                    && matches!(
                        span.kind,
                        DestKind::Inline | DestKind::Image | DestKind::Reference
                    ))
                    || (page.is_some() && new_url.contains_key(path.as_path()));
                if pages_move && counts {
                    problems.push(MoveProblem::Placeholder {
                        path: path.clone(),
                        line: line_of(span.range.start),
                    });
                }
                continue;
            }
            let html = span.kind == DestKind::HtmlAttr;
            let mut range = span.range.clone();
            if html {
                // A browser ignores spaces and control characters around the value.
                let ignored = |c: char| c == ' ' || c.is_ascii_control();
                let value = &text[range.clone()];
                range.start += value.len() - value.trim_start_matches(ignored).len();
                range.end -= value.len() - value.trim_end_matches(ignored).len();
                range.end = range.end.max(range.start);
            }
            let written = &text[range.clone()];
            // An HTML value is the written bytes with entities decoded.
            let url = match html {
                true => splice::unescape(written),
                false => span.url.clone(),
            };
            let url_path = &url[..url.find(['?', '#']).unwrap_or(url.len())];
            // In Markdown, bytes can be kept only where the destination is written as its URL, with no escapes.
            let reusable = html || written == url_path;
            let new_text = match links::parse_source_link(&url) {
                // Source links: in Markdown, and in raw HTML only with `@/`; relative ones only in pages.
                Some(Ok(link))
                    if markdown
                        && (!html || link.rooted)
                        && (link.rooted || shape == Shape::Page) =>
                {
                    let base = match (link.rooted, &content_rel) {
                        (true, _) => Vec::new(),
                        (false, Some(rel)) => rel.parent().map(segments).unwrap_or_default(),
                        (false, None) => continue,
                    };
                    let Some(target) =
                        joined(&base, &link.path).map(|t| t.iter().collect::<PathBuf>())
                    else {
                        continue;
                    };
                    if !pages.contains(&target) {
                        continue;
                    }
                    let target_after = content_after(&target);
                    let target_segs = segments(&target_after);
                    if link.rooted {
                        if target_after == target {
                            continue;
                        }
                        let rest = written.strip_prefix("@/").unwrap_or(written);
                        format!(
                            "@/{}",
                            write_path(rest, reusable, html, &target_segs.join("/"))
                        )
                    } else {
                        let Some(rel) = &content_rel else {
                            continue;
                        };
                        let dir_after = content_after(rel)
                            .parent()
                            .map(segments)
                            .unwrap_or_default();
                        if joined(&dir_after, &link.path).as_ref() == Some(&target_segs) {
                            continue;
                        }
                        write_path(written, reusable, html, &relative(&dir_after, &target_segs))
                    }
                }
                Some(_) => continue,
                None => {
                    if url_path.is_empty()
                        || links::has_scheme(url_path)
                        || url_path.starts_with("//")
                    {
                        continue;
                    }
                    match url_path.strip_prefix('/') {
                        // Root-relative, under one of the site's base paths.
                        Some(_) => {
                            // Each base path the link could be under, until one reaches a moved file.
                            let Some((base, to)) = bases.iter().find_map(|b| {
                                let rest = url_path.strip_prefix(b.as_str())?;
                                let site_path =
                                    normalized(&links::percent_decode(&format!("/{rest}")));
                                let to = find_form(&site_path, |u| file_moves.get(u).cloned())?;
                                Some((b, to))
                            }) else {
                                continue;
                            };
                            let written_rest = written.get(base.len()..).unwrap_or("");
                            format!(
                                "{base}{}",
                                write_path(written_rest, reusable, html, &to[1..])
                            )
                        }
                        // Relative to the page's URL, in a page only.
                        None => {
                            let Some(page) = page.filter(|_| shape == Shape::Page) else {
                                continue;
                            };
                            let decoded = links::percent_decode(url_path);
                            let in_dir = |page_url: &str| {
                                let dir = &page_url[..page_url.rfind('/').map_or(0, |i| i + 1)];
                                normalized(&format!("{dir}{decoded}"))
                            };
                            let Some(to) = find_form(&in_dir(&page.route.url), |u| {
                                file_moves
                                    .get(u)
                                    .cloned()
                                    .or_else(|| known.contains(u).then(|| u.to_string()))
                            }) else {
                                continue;
                            };
                            let page_url = new_url
                                .get(path.as_path())
                                .copied()
                                .unwrap_or(&page.route.url);
                            if in_dir(page_url) == to {
                                continue;
                            }
                            write_path(
                                written,
                                reusable,
                                html,
                                &relative_url(&url_dir(page_url), &to),
                            )
                        }
                    }
                }
            };
            if new_text != written {
                // The change covers the whole value, keeping the spaces around it.
                let new_text = format!(
                    "{}{new_text}{}",
                    &text[span.range.start..range.start],
                    &text[range.end..span.range.end]
                );
                changes.push((span.range.clone(), new_text));
            }
        }
        if changes.is_empty() {
            continue;
        }
        // Each edited file is checked: the same links, with only these destinations changed.
        let mut edited = text.clone();
        let mut sorted = changes.clone();
        sorted.sort_by_key(|c| std::cmp::Reverse(c.0.start));
        for (range, new) in &sorted {
            edited.replace_range(range.clone(), new);
        }
        if let Err(at) = linkspan::verify_as(shape, &text, &edited, math, &changes) {
            problems.push(MoveProblem::CantLocate {
                path: path.clone(),
                line: at.line,
            });
            continue;
        }
        let file = after(&path);
        edits.extend(changes.into_iter().map(|(range, text)| Edit {
            file: file.clone(),
            source: path.clone(),
            range,
            text,
        }));
    }
    (edits, problems)
}

/// Works out the whole move: what is renamed, every link edit, the aliases moved pages get, what the moved site's
/// checks would reject, and notes. Nothing on disk changes.
pub fn plan(site: &Site, req: &MoveRequest) -> MovePlan {
    // Where a paired file's numbered pages go isn't worked out yet, so such a move is refused before anything else
    // about it is.
    let paired = paired_files(site, req);
    if !paired.is_empty() {
        return MovePlan {
            problems: paired
                .into_iter()
                .map(|file| MoveProblem::Paired { file })
                .collect(),
            ..MovePlan::default()
        };
    }
    let (moved, mut problems) = moved(site, req);
    // A fixed name that's also taken is one problem, not two.
    let fixed: Vec<PathBuf> = problems
        .iter()
        .filter_map(|p| match p {
            MoveProblem::FixedName { path } => Some(path.clone()),
            _ => None,
        })
        .collect();
    problems.retain(|p| {
        !matches!(p, MoveProblem::DestinationExists { existing, .. } if fixed.contains(existing))
    });
    let mut out = MovePlan::default();
    let (Some((side, from)), Some(dest)) = (
        top_of(&req.from),
        destination(site, req).and_then(|d| top_of(&d)).map(|t| t.1),
    ) else {
        out.problems = problems;
        return out;
    };
    let root = site.root.as_path();
    let is_dir = root.join(&from).is_dir();
    // A folder moves whole even when nothing in it is a page or a file of its own, such as one of folder scripts.
    if moved.is_empty() && !is_dir {
        out.problems = problems;
        return out;
    }
    out.renames.push((from.clone(), dest.clone()));
    if !is_dir {
        out.renames
            .extend(moved.iter().filter_map(|m| m.sidecar.clone()));
    }
    let (edits, link_problems) = link_edits(site, &moved, &from, &dest);
    out.edits = edits;
    problems.extend(link_problems);
    // `[collections]` and `scripts` lists that name what moves, and the collections after the move.
    let collections = collection_edits(site, &from, &dest, is_dir);
    out.edits.extend(collections.edits);
    out.notes.extend(collections.notes.iter().cloned());
    // An edit that can't be made already says why the collections would be wrong after the move.
    let collections_placed = collections.problems.is_empty();
    problems.extend(collections.problems);
    if side == Top::Content && is_dir {
        let (edits, found) = script_edits(site, &out.renames);
        out.edits.extend(edits);
        problems.extend(found);
    }
    let (defs_after, def_errors) = match side {
        Top::Content => {
            let made = match is_dir {
                true => Some(dest.as_path()),
                false => dest.parent(),
            };
            let dirs = content_dirs_after(site, &out.renames, made);
            let (defs, errors) =
                crate::collections::Defs::resolve(root, &collections.config, &dirs);
            // Only the errors the move brings.
            let now = content_dirs_after(site, &[], None);
            let before: HashSet<String> =
                crate::collections::Defs::resolve(root, &site.config, &now)
                    .1
                    .iter()
                    .map(|e| e.to_string())
                    .collect();
            let errors = errors
                .into_iter()
                .filter(|e| !before.contains(&e.to_string()))
                .collect();
            (defs, errors)
        }
        Top::Static => ((*site.collections).clone(), Vec::new()),
    };
    // A collection that scripts read by its name mustn't lose it. One that isn't set up is only in the build while a
    // page is in it.
    if side == Top::Content {
        let mut kept: HashSet<String> = HashSet::new();
        for page in site.pages.iter().filter(|p| !p.from_static) {
            let rel_after = renamed(&out.renames, &Path::new("content").join(&page.rel));
            let rel_after = rel_after.strip_prefix("content").unwrap_or(&rel_after);
            kept.extend(defs_after.keys_for(page, rel_after, &collections.config));
        }
        for def in site.collections.iter() {
            let survives = |d: &&crate::collections::Def| {
                d.name == def.name && (d.configured || kept.contains(&d.key))
            };
            // A key that can't be renamed is a problem already.
            if defs_after.iter().any(|d| survives(&d))
                || collections.rename_failed.as_ref() == Some(&def.key)
            {
                continue;
            }
            let key_after = match &collections.renamed {
                Some((prev, new)) if *prev == def.key => new.clone(),
                _ => def.key.clone(),
            };
            let files = collection_readers(site, &def.name);
            if !files.is_empty() {
                problems.push(MoveProblem::CollectionReadBy {
                    name: def.name.clone(),
                    new: defs_after
                        .get(&key_after)
                        .filter(|d| d.configured || kept.contains(&d.key))
                        .map(|d| d.name.clone()),
                    files,
                });
            }
        }
    }
    let key_after = |key: &str| match &collections.renamed {
        Some((prev, new)) if prev == key => new.clone(),
        _ => key.to_string(),
    };
    let renames = out.renames.clone();
    // The places scripts read each collection by its name.
    let mut readers: HashMap<String, Vec<(PathBuf, usize)>> = HashMap::new();
    // The folder scripts that run for pages in `dir`, each as the file it is after the move.
    let script_chain = |d: &DirDefaults, dir: &Path| -> Vec<PathBuf> {
        let mut chain = Vec::new();
        for (values, file) in d.layers_for(dir) {
            let file = file.strip_prefix(root).unwrap_or(file);
            let file_dir = file.parent().unwrap_or(Path::new(""));
            for entry in dirs::scripts_in(values) {
                if let Some(target) = norm(&file_dir.join(entry)) {
                    chain.push(renamed(&renames, &target));
                }
            }
        }
        chain
    };

    // A file's own page stands for the file: the pages made from it are made again from it where it goes.
    let by_source: HashMap<&Path, &Page> = site
        .pages
        .iter()
        .filter(|p| !p.is_derived())
        .map(|p| (p.source.as_path(), p))
        .collect();
    let dirs_now = (side == Top::Content).then(|| load_dirs(site));
    let dirs = dirs_after(site, side, is_dir, &from, &dest);
    // A folder script that a list above a folder names already would run twice for its pages.
    if let (Some(now), Some(after)) = (&dirs_now, &dirs) {
        let twice = |d: &DirDefaults, renames: &[(PathBuf, PathBuf)]| {
            let mut out: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::new();
            let targets = |values, file: &Path| -> Vec<PathBuf> {
                let file = file.strip_prefix(root).unwrap_or(file);
                let file_dir = file.parent().unwrap_or(Path::new(""));
                dirs::scripts_in(values)
                    .into_iter()
                    .filter_map(|entry| norm(&file_dir.join(entry)))
                    .map(|target| renamed(renames, &target))
                    .collect()
            };
            for (rel_dir, values, file) in d.files() {
                for target in targets(values, file) {
                    let outer = d
                        .layers_for(rel_dir)
                        .into_iter()
                        .filter(|(_, f)| *f != file)
                        .find(|(v, f)| targets(v, f).contains(&target));
                    if let Some((_, outer)) = outer {
                        let rel = |f: &Path| f.strip_prefix(root).unwrap_or(f).to_path_buf();
                        out.push((rel(file), target, renamed(renames, &rel(outer))));
                    }
                }
            }
            out
        };
        let before = twice(now, &[]);
        for (file, target, outer) in twice(after, &renames) {
            if before.iter().any(|(f, _, _)| *f == file) {
                continue;
            }
            problems.push(MoveProblem::ScriptTwice {
                file,
                script: target,
                outer,
            });
        }
    }
    // Each moved page's place afterwards, with its aliases added, and whether it is a draft there.
    let mut routed: HashMap<PathBuf, (Routed, bool)> = HashMap::new();
    for m in &moved {
        let Some(page) = by_source.get(root.join(&m.source).as_path()).copied() else {
            continue;
        };
        let Ok(placed) = route_at(site, page, root, &m.dest, side, dirs.as_ref(), &[], None) else {
            continue;
        };
        let mut added = Vec::new();
        // Only a page under content/ takes aliases: an `.html` template there, or a Markdown page.
        let takes_aliases = side == Top::Content
            && (m.kind == MovedKind::Page
                || m.source
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("html")));
        if takes_aliases {
            let new_file = &placed.placed.route.file;
            let listed = |a: &str| {
                page.redirects
                    .as_ref()
                    .is_some_and(|r| r.aliases.iter().any(|l| &**l == a))
            };
            if !same_file(&page.route.file, new_file) && !listed(&m.prev_url) {
                added.push(m.prev_url.clone());
            }
            // Each `prev_address` redirect the new place would lose.
            let prev_after = placed
                .placed
                .redirects
                .as_deref()
                .map_or(&[][..], |r| &r.prev);
            for prev in page.redirects.as_deref().map_or(&[][..], |r| &r.prev) {
                if !prev_after.contains(prev)
                    && !same_file(&route_for_address(prev).file, new_file)
                    && !listed(prev)
                    && !added.iter().any(|a| **a == **prev)
                {
                    added.push(prev.to_string());
                }
            }
        }
        let mut good = Vec::new();
        for alias in added {
            match redirects::check_alias(&alias) {
                Ok(()) => good.push(alias),
                Err(reason) => problems.push(MoveProblem::BadAlias {
                    page: m.source.clone(),
                    alias,
                    reason,
                }),
            }
        }
        if !good.is_empty() {
            let text = fs::read_to_string(&page.source).unwrap_or_default();
            let refs: Vec<&str> = good.iter().map(String::as_str).collect();
            match fmedit::add_aliases(&text, &refs) {
                Ok(insert) => {
                    if let Some((range, text)) = insert {
                        out.edits.push(Edit {
                            file: m.dest.clone(),
                            source: m.source.clone(),
                            range,
                            text,
                        });
                    }
                    out.aliases.push((m.dest.clone(), good.clone()));
                }
                Err(reason) => problems.push(MoveProblem::FrontMatter {
                    page: m.source.clone(),
                    reason,
                }),
            }
        }
        // A `generate` file's pages keep their addresses through the patterns added to its `generate.prev_address`.
        let mut prev_list: Option<Vec<String>> = None;
        if side == Top::Content && page.generator.is_some() {
            let rel_after = m.dest.strip_prefix("content").unwrap_or(&m.dest);
            match frozen_patterns(site, page, &placed, rel_after) {
                Ok(None) => {}
                Ok(Some(frozen)) => {
                    let text = fs::read_to_string(&page.source).unwrap_or_default();
                    match fmedit::set_generate_prev_address(&text, &frozen.list) {
                        Ok(edits) => {
                            out.edits
                                .extend(edits.into_iter().map(|(range, text)| Edit {
                                    file: m.dest.clone(),
                                    source: m.source.clone(),
                                    range,
                                    text,
                                }));
                            if !frozen.added.is_empty() {
                                out.prev_patterns.push((m.dest.clone(), frozen.added));
                            }
                            if !frozen.replaced.is_empty() {
                                out.replaced_patterns
                                    .push((m.dest.clone(), frozen.replaced));
                            }
                            prev_list = Some(frozen.list);
                        }
                        Err(reason) => problems.push(MoveProblem::PrevPatterns {
                            file: m.source.clone(),
                            patterns: frozen.added,
                            replaced: frozen.replaced,
                            reason,
                        }),
                    }
                }
                Err(problem) => problems.push(problem),
            }
        }
        let final_route = match good.is_empty() && prev_list.is_none() {
            true => placed,
            false => {
                let prev = prev_list.as_deref();
                match route_at(site, page, root, &m.dest, side, dirs.as_ref(), &good, prev) {
                    Ok(r) => r,
                    Err(_) => placed,
                }
            }
        };
        let rel_after = m.dest.strip_prefix(top_name(side)).unwrap_or(&m.dest);
        let dir_after = rel_after.parent().unwrap_or(Path::new(""));
        // Its own `draft`, with the folder defaults at its new place; folders and drafted `index.md` pages are
        // worked out for every page below.
        let draft = final_route.front_matter.draft;
        // Folder defaults that differ at the new place, besides the address they give.
        if let (Some(now), Some(after)) = (&dirs_now, &dirs)
            && !page.from_static
        {
            let dir_now = page.rel.parent().unwrap_or(Path::new(""));
            let (a, b) = (
                now.defaults_for(dir_now).value,
                after.defaults_for(dir_after).value,
            );
            let mut keys: Vec<&str> = a
                .keys()
                .chain(b.keys())
                .filter(|k| !matches!(k.as_str(), "address" | "prev_address"))
                .filter(|k| a.get(*k) != b.get(*k))
                .map(String::as_str)
                .collect();
            // The modules each `_dir.toml` binds, which the defaults leave out; the same names in another file can
            // be other modules.
            let modules = |d: &DirDefaults, dir: &Path| -> Vec<(serde_json::Value, PathBuf)> {
                d.layers_for(dir)
                    .into_iter()
                    .filter_map(|(values, file)| {
                        Some((values.get(bindings::KEY)?.clone(), file.to_path_buf()))
                    })
                    .collect()
            };
            if modules(now, dir_now) != modules(after, dir_after) {
                keys.push(bindings::KEY);
            }
            if script_chain(now, dir_now) != script_chain(after, dir_after) {
                keys.push(dirs::SCRIPTS_KEY);
            }
            keys.sort();
            keys.dedup();
            if !keys.is_empty() {
                let keys: Vec<String> = keys.iter().map(|k| format!("`{k}`")).collect();
                out.notes.push(Note {
                    file: m.dest.clone(),
                    line: 1,
                    text: format!(
                        "takes other folder defaults at its new place, so it may look different: {}",
                        keys.join(", ")
                    ),
                });
            }
        }
        // The collections it is in at its new place, each one that moves with it counted as the same. Only those that
        // are set up, or that scripts read by name, are worth a note: every top folder is a collection of its own.
        if side == Top::Content && !page.from_static {
            let before: Vec<String> = page.memberships.keys.iter().map(|k| key_after(k)).collect();
            let after = defs_after.keys_for(page, rel_after, &collections.config);
            let mut worth = |def: &crate::collections::Def| -> Option<String> {
                let at = readers
                    .entry(def.name.clone())
                    .or_insert_with(|| collection_readers(site, &def.name));
                if at.is_empty() {
                    return def.configured.then(|| format!("`{}`", def.name));
                }
                let at: Vec<String> = at
                    .iter()
                    .map(|(f, line)| format!("{}:{line}", slashed(&renamed(&renames, f))))
                    .collect();
                Some(format!("`{}` (read at {})", def.name, at.join(", ")))
            };
            let leaves: Vec<String> = page
                .memberships
                .keys
                .iter()
                .filter(|k| !after.contains(&key_after(k)))
                .filter_map(|k| site.collections.get(k).and_then(&mut worth))
                .collect();
            let joins: Vec<String> = after
                .iter()
                .filter(|k| !before.contains(k))
                .filter_map(|k| defs_after.get(k).and_then(&mut worth))
                .collect();
            let shown = |names: Vec<String>| names.join(", ");
            let mut parts = Vec::new();
            if !leaves.is_empty() {
                parts.push(format!("leaves {}", shown(leaves)));
            }
            if !joins.is_empty() {
                parts.push(format!("joins {}", shown(joins)));
            }
            if !parts.is_empty() {
                out.notes.push(Note {
                    file: m.dest.clone(),
                    line: 1,
                    text: format!(
                        "is in other collections at its new place: {}",
                        parts.join("; ")
                    ),
                });
            }
        }
        routed.insert(m.source.clone(), (final_route, draft));
    }

    // Every page's draft state after the move, which a drafted `index.md` or `_dir.toml` moving can change for pages
    // that stay.
    let drafted = drafts_after(site, &moved, &routed, dirs.as_ref(), side);
    let is_draft_now = |p: &Path| {
        by_source
            .get(root.join(p).as_path())
            .is_some_and(|p| p.draft_excluded)
    };
    let is_draft_after = |p: &Path| drafted.get(p).copied().unwrap_or(false);
    // A published page mustn't link to a draft, where it doesn't now.
    let mut drafts: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
    for (linker, target) in source_linkers(site) {
        let target = Path::new("content").join(target);
        if !by_source.contains_key(root.join(&target).as_path()) {
            continue;
        }
        let broken_after = !is_draft_after(&linker) && is_draft_after(&target);
        let broken_now = !is_draft_now(&linker) && is_draft_now(&target);
        if !broken_after || broken_now {
            continue;
        }
        match drafts.iter_mut().find(|(t, _)| *t == target) {
            Some((_, from)) if from.contains(&linker) => {}
            Some((_, from)) => from.push(linker),
            None => drafts.push((target, vec![linker])),
        }
    }
    drafts.sort();
    problems.extend(drafts.into_iter().map(|(page, mut linked_from)| {
        linked_from.sort();
        MoveProblem::Draft { page, linked_from }
    }));
    let newly_drafted: HashSet<PathBuf> = moved
        .iter()
        .filter(|m| is_draft_after(&m.source) && !is_draft_now(&m.source))
        .map(|m| m.source.clone())
        .collect();

    // A destination that's refused already says why the moved site would be wrong.
    let refused = problems.iter().any(|p| {
        matches!(
            p,
            MoveProblem::FixedName { .. }
                | MoveProblem::DestinationExists { .. }
                | MoveProblem::SidecarOntoScript { .. }
        )
    });
    let mut derived_urls = Vec::new();
    if !refused {
        let after = (side == Top::Content).then_some(CollectionsAfter {
            defs: &defs_after,
            config: &collections.config,
        });
        let (errors, derived) =
            moved_site_errors(site, &moved, &routed, &drafted, &out.renames, after);
        derived_urls = derived.urls;
        problems.extend(
            errors
                .into_iter()
                .chain(def_errors.into_iter().filter(|_| collections_placed))
                .map(MoveProblem::WouldCollide),
        );
        // A file whose patterns `mv` couldn't work out is reported already, with why.
        let named: Vec<PathBuf> = problems
            .iter()
            .filter_map(|p| match p {
                MoveProblem::Unredirected { file, .. } | MoveProblem::PrevPatterns { file, .. } => {
                    Some(file.clone())
                }
                _ => None,
            })
            .collect();
        problems.extend(derived.problems.into_iter().filter(|p| match p {
            MoveProblem::Unredirected { file, .. }
            | MoveProblem::LostPage { file, .. }
            | MoveProblem::LostTermPage { file, .. } => !named.contains(file),
            _ => true,
        }));
        out.notes.extend(derived.notes);
    }
    problems.extend(script_references(site, &moved, &out.renames));
    problems.extend(css_references(site, &out.renames));
    let (notes, found) = mentions(
        site,
        &moved,
        &derived_urls,
        &newly_drafted,
        &out.edits,
        &problems,
    );
    out.notes.extend(notes);
    problems.extend(found);
    // Each edited file as planned; one reached through a symbolic link would be replaced by a plain file.
    let mut edited: Vec<&Path> = out.edits.iter().map(|e| e.source.as_path()).collect();
    edited.sort();
    edited.dedup();
    for path in edited {
        let full = root.join(path);
        if fs::symlink_metadata(&full).is_ok_and(|m| m.file_type().is_symlink()) {
            problems.push(MoveProblem::Symlink {
                path: path.to_path_buf(),
            });
        }
        let text = fs::read_to_string(&full).unwrap_or_default();
        out.planned.push((path.to_path_buf(), text_hash(&text)));
    }
    out.problems = problems;
    out
}

/// `path` (relative to the root) with `.` and `..` applied, `None` when it climbs above the root.
fn norm(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::Normal(n) => out.push(n),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            _ => return None,
        }
    }
    Some(out)
}

/// Code `mv` doesn't rewrite: a block, a script file, or front matter `modules`.
struct Chunk {
    /// The file it's in, relative to the root, which relative names are resolved against.
    file: PathBuf,
    code: String,
    /// The line of the file the code starts on.
    line: usize,
    /// The page whose links the code makes, relative to the root, for relative `.md` links.
    page: Option<PathBuf>,
}

/// Every block of the site's pages, includes, templates and layouts, and every script file.
fn script_chunks(site: &Site) -> Vec<Chunk> {
    let root = site.root.as_path();
    let math = site.config.markdown.math;
    let rel = |p: &Path| p.strip_prefix(root).unwrap_or(p).to_path_buf();
    let mut out = Vec::new();
    let push_blocks =
        |out: &mut Vec<Chunk>, file: &Path, text: &str, shape: Shape, page: Option<PathBuf>| {
            let (body, body_line) = match shape {
                Shape::Page | Shape::Template => match frontmatter::parse_raw(text) {
                    Ok(raw) => (raw.body, raw.body_line),
                    Err(_) => return,
                },
                _ => (text, 1),
            };
            let extracted = match shape {
                Shape::Page | Shape::Include => {
                    crate::blocks::extract(body, body_line, &crate::page::code_ranges(body, math))
                }
                _ => crate::blocks::extract_all(body, body_line),
            };
            let Ok(extracted) = extracted else {
                return;
            };
            out.extend(extracted.blocks.into_iter().map(|b| Chunk {
                file: file.to_path_buf(),
                code: b.source,
                line: b.span.line,
                page: page.clone(),
            }));
        };
    for (path, shape, page) in link_files(site) {
        let Ok(text) = fs::read_to_string(root.join(&path)) else {
            continue;
        };
        let page_of = page
            .filter(|p| p.kind == PageKind::Markdown && !p.from_static)
            .map(|_| path.clone());
        push_blocks(&mut out, &path, &text, shape, page_of.clone());
        // A page's own `modules` are names resolved against the page.
        if page.is_some()
            && let Ok(raw) = frontmatter::parse_raw(&text)
            && let Some(serde_json::Value::Array(names)) = raw.value.get(bindings::KEY)
        {
            for name in names.iter().filter_map(|n| n.as_str()) {
                out.push(Chunk {
                    file: path.clone(),
                    code: format!("import {:?}", name),
                    line: line_mentioning(&text, name),
                    page: None,
                });
            }
        }
    }
    // Folder defaults' `modules`, resolved against their `_dir.toml`.
    for (_, values, source) in load_dirs(site).files() {
        if let Some(serde_json::Value::Array(names)) = values.get(bindings::KEY) {
            let text = fs::read_to_string(source).unwrap_or_default();
            for name in names.iter().filter_map(|n| n.as_str()) {
                out.push(Chunk {
                    file: rel(source),
                    code: format!("import {:?}", name),
                    line: line_mentioning(&text, name),
                    page: None,
                });
            }
        }
    }
    let sidecar_of: HashMap<PathBuf, PathBuf> = site
        .pages
        .iter()
        .filter(|p| p.kind == PageKind::Markdown && !p.from_static)
        .filter_map(|p| Some((rel(p.sidecar.as_ref()?), rel(&p.source))))
        .collect();
    for dir in ["content", "static", "modules", "layouts", "includes"] {
        for entry in walkdir::WalkDir::new(root.join(dir))
            .sort_by_file_name()
            .into_iter()
            .filter_entry(site.config.ignore.keeps(root))
            .filter_map(Result::ok)
            .filter(|e| e.path().is_file())
        {
            let path = rel(entry.path());
            if !path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("rhai"))
            {
                continue;
            }
            let Ok(code) = fs::read_to_string(entry.path()) else {
                continue;
            };
            out.push(Chunk {
                page: sidecar_of.get(&path).cloned(),
                file: path,
                code,
                line: 1,
            });
        }
    }
    out
}

/// The line of `text` where `needle` first appears, or 1.
fn line_mentioning(text: &str, needle: &str) -> usize {
    text.find(needle)
        .map_or(1, |at| text[..at].matches('\n').count() + 1)
}

/// Each source path and relative name in code `mv` doesn't rewrite that the move would break.
fn script_references(
    site: &Site,
    moved: &[Moved],
    renames: &[(PathBuf, PathBuf)],
) -> Vec<MoveProblem> {
    let after = |p: &Path| renamed(renames, p);
    let moving_pages: HashSet<&Path> = moved
        .iter()
        .filter(|m| matches!(m.kind, MovedKind::Page | MovedKind::Template))
        .map(|m| m.source.as_path())
        .collect();
    let root = site.root.as_path();
    let pages: HashSet<PathBuf> = site
        .pages
        .iter()
        .filter(|p| p.kind == PageKind::Markdown && !p.from_static)
        .map(|p| {
            p.source
                .strip_prefix(root)
                .unwrap_or(&p.source)
                .to_path_buf()
        })
        .collect();
    let mut problems = Vec::new();
    let mut seen: HashSet<(PathBuf, usize, String)> = HashSet::new();
    for chunk in script_chunks(site) {
        for lit in rhai_literals::literals(&chunk.code) {
            let line = chunk.line + lit.line - 1;
            let text = lit.text.as_str();
            let mut report = |problem: MoveProblem, key: String| {
                if seen.insert((chunk.file.clone(), line, key)) {
                    problems.push(problem);
                }
            };
            // `@/` source paths, anywhere in the literal.
            for (at, _) in text.match_indices("@/") {
                let path = source_path_at(&text[at + 2..]);
                if !path.ends_with(".md") {
                    continue;
                }
                let Some(target) = norm(&Path::new("content").join(links::percent_decode(path)))
                else {
                    continue;
                };
                if moving_pages.contains(target.as_path()) && after(&target) != target {
                    let written = format!("@/{path}");
                    report(
                        MoveProblem::SourceReference {
                            file: chunk.file.clone(),
                            line,
                            text: written.clone(),
                        },
                        written,
                    );
                }
            }
            let callee = lit.callee.as_deref();
            // Relative `.md` links a page's code makes, resolved against the page.
            if let Some(page) = &chunk.page {
                let candidates: Vec<&str> = text
                    .match_indices("](")
                    .map(|(at, _)| source_path_at(&text[at + 2..]))
                    .collect();
                for path in candidates {
                    if !path.ends_with(".md")
                        || path.starts_with(['@', '/', '.'])
                            && !path.starts_with("./")
                            && !path.starts_with("../")
                        || links::has_scheme(path)
                    {
                        continue;
                    }
                    let decoded = links::percent_decode(path);
                    let dir = page.parent().unwrap_or(Path::new(""));
                    let Some(target) = norm(&dir.join(&decoded)) else {
                        continue;
                    };
                    if !pages.contains(&target) {
                        continue;
                    }
                    let page_after = after(page);
                    let reached =
                        norm(&page_after.parent().unwrap_or(Path::new("")).join(&decoded));
                    if reached.as_ref() != Some(&after(&target)) {
                        report(
                            MoveProblem::SourceReference {
                                file: chunk.file.clone(),
                                line,
                                text: path.to_string(),
                            },
                            path.to_string(),
                        );
                    }
                }
            }
            // Relative include and module names, resolved against the file that writes them.
            let module = match callee {
                Some("include") => false,
                Some("import") => true,
                _ => continue,
            };
            if !(text.starts_with("./") || text.starts_with("../")) {
                continue;
            }
            let file_name = match module && !text.to_ascii_lowercase().ends_with(".rhai") {
                true => format!("{text}.rhai"),
                false => text.to_string(),
            };
            let dir = chunk.file.parent().unwrap_or(Path::new(""));
            let Some(target) = norm(&dir.join(&file_name)) else {
                continue;
            };
            let file_after = after(&chunk.file);
            let reached = norm(
                &file_after
                    .parent()
                    .unwrap_or(Path::new(""))
                    .join(&file_name),
            );
            if reached.as_ref() != Some(&after(&target)) {
                report(
                    MoveProblem::RelativeName {
                        file: chunk.file.clone(),
                        line,
                        name: text.to_string(),
                    },
                    text.to_string(),
                );
            }
        }
    }
    problems
}

/// The path at the start of `text`, up to a space, a quote, a bracket, `#` or `?`.
fn source_path_at(text: &str) -> &str {
    let end = text
        .find(|c: char| c.is_whitespace() || "\"'`()<>[]#?".contains(c))
        .unwrap_or(text.len());
    &text[..end]
}

/// Mentions of what moves where `mv` doesn't rewrite them, found by a plain search of the site's text files: a
/// note for a page that keeps its previous address as an alias, or a generated or numbered page whose address moves
/// from the first of a pair of `derived` to the second, and a problem for anything else. What `edits` rewrite and
/// places already reported in `problems` are left out.
fn mentions(
    site: &Site,
    moved: &[Moved],
    derived: &[(String, String, bool)],
    newly_drafted: &HashSet<PathBuf>,
    edits: &[Edit],
    problems: &[MoveProblem],
) -> (Vec<Note>, Vec<MoveProblem>) {
    let root = site.root.as_path();
    let bases = base_paths(site);
    // (needle, its new form, whether it's a note, whether a redirect keeps it working).
    let mut needles: Vec<(String, String, bool, bool)> = Vec::new();
    for m in moved.iter().filter(|m| m.prev_url != m.url) {
        // A page that becomes a draft has no redirect written, so a mention of it breaks.
        let aliased = !newly_drafted.contains(&m.source)
            && m.source.starts_with("content")
            && (m.kind == MovedKind::Page
                || (m.kind == MovedKind::Template
                    && m.source
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("html"))));
        for base in &bases {
            needles.push((
                format!("{base}{}", &m.prev_url[1..]),
                format!("{base}{}", &m.url[1..]),
                aliased,
                true,
            ));
        }
        if aliased {
            needles.push((slashed(&m.source), slashed(&m.dest), true, true));
        }
    }
    // A generated or numbered page has no source of its own to name, and any redirect from its previous address
    // comes from the file that makes it; one with none is still only a note, as the move is allowed.
    for (prev, url, redirected) in derived {
        for base in &bases {
            needles.push((
                format!("{base}{}", prev.trim_start_matches('/')),
                format!("{base}{}", url.trim_start_matches('/')),
                true,
                *redirected,
            ));
        }
    }
    needles.sort();
    needles.dedup();
    if needles.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let reported: HashSet<(PathBuf, usize)> = problems
        .iter()
        .filter_map(|p| match p {
            MoveProblem::SourceReference { file, line, .. }
            | MoveProblem::RelativeName { file, line, .. }
            | MoveProblem::StaticReference { file, line, .. }
            | MoveProblem::Placeholder { path: file, line }
            | MoveProblem::CantLocate { path: file, line } => Some((file.clone(), *line)),
            _ => None,
        })
        .collect();
    // What the plan already rewrites isn't a mention.
    let mut spans_of: HashMap<&Path, Vec<Range<usize>>> = HashMap::new();
    for e in edits {
        spans_of
            .entry(e.source.as_path())
            .or_default()
            .push(e.range.clone());
    }
    let mut files: Vec<PathBuf> = Vec::new();
    for dir in [
        "content", "static", "includes", "layouts", "modules", "data",
    ] {
        files.extend(
            walkdir::WalkDir::new(root.join(dir))
                .sort_by_file_name()
                .into_iter()
                .filter_entry(site.config.ignore.keeps(root))
                .filter_map(Result::ok)
                .filter(|e| e.path().is_file())
                .map(|e| {
                    e.path()
                        .strip_prefix(root)
                        .unwrap_or(e.path())
                        .to_path_buf()
                }),
        );
    }
    if let Ok(entries) = fs::read_dir(root) {
        let mut configs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| PathBuf::from(e.file_name()))
            .filter(|n| {
                let n = n.to_string_lossy();
                n.starts_with("reuben") && n.ends_with(".toml")
            })
            .collect();
        configs.sort();
        files.extend(configs);
    }
    // Included config files may live anywhere in the site.
    for file in &config_files(site) {
        let rel = file.strip_prefix(root).unwrap_or(file).to_path_buf();
        if !files.contains(&rel) {
            files.push(rel);
        }
    }
    let path_char = |c: char| c.is_alphanumeric() || "/._-%~".contains(c);
    let (mut notes, mut found) = (Vec::new(), Vec::new());
    for file in files {
        if !is_text_file(&file) {
            continue;
        }
        let Ok(text) = fs::read_to_string(root.join(&file)) else {
            continue;
        };
        let spans = spans_of.get(file.as_path()).map_or(&[][..], Vec::as_slice);
        let mut seen: HashSet<(usize, &str)> = HashSet::new();
        for (needle, new, note, redirected) in &needles {
            for (at, _) in text.match_indices(needle.as_str()) {
                let end = at + needle.len();
                let before_ok = !text[..at].chars().next_back().is_some_and(path_char);
                let after_ok = !text[end..].chars().next().is_some_and(|c| {
                    c.is_alphanumeric()
                        || "._-%~".contains(c)
                        || (c == '/' && !needle.ends_with('/'))
                });
                if !before_ok || !after_ok {
                    continue;
                }
                if spans.iter().any(|s| s.start < end && at < s.end) {
                    continue;
                }
                let line = text[..at].matches('\n').count() + 1;
                if reported.contains(&(file.clone(), line)) || !seen.insert((line, needle.as_str()))
                {
                    continue;
                }
                match note {
                    true => notes.push(Note {
                        file: file.clone(),
                        line,
                        text: match redirected {
                            true => format!("mentions `{needle}`, which moves to `{new}`"),
                            false => format!(
                                "mentions `{needle}`, which moves to `{new}` with no redirect, so the link breaks"
                            ),
                        },
                    }),
                    false => found.push(MoveProblem::StaticReference {
                        file: file.clone(),
                        line,
                        text: needle.clone(),
                    }),
                }
            }
        }
    }
    (notes, found)
}

/// Whether `path` is a text file the search reads, by its extension or its name.
fn is_text_file(path: &Path) -> bool {
    const EXTENSIONS: &[&str] = &[
        "md",
        "html",
        "htm",
        "css",
        "js",
        "mjs",
        "json",
        "toml",
        "yaml",
        "yml",
        "xml",
        "txt",
        "rhai",
        "svg",
        "csv",
        "webmanifest",
    ];
    if path
        .file_name()
        .is_some_and(|n| n == "_headers" || n == "_redirects")
    {
        return true;
    }
    path.extension().is_some_and(|e| {
        let e = e.to_string_lossy().to_ascii_lowercase();
        EXTENSIONS.contains(&e.as_str())
    })
}

fn top_name(side: Top) -> &'static str {
    match side {
        Top::Content => "content",
        Top::Static => "static",
    }
}

/// Whether each page (by its path relative to the root before the move) is a draft after it: its own `draft`, a
/// `_dir.toml` with `draft = true` over its new folder, or a drafted `index.md` above it, as the build works it out.
fn drafts_after(
    site: &Site,
    moved: &[Moved],
    routed: &HashMap<PathBuf, (Routed, bool)>,
    dirs: Option<&DirDefaults>,
    side: Top,
) -> HashMap<PathBuf, bool> {
    let root = site.root.as_path();
    // Under static/ nothing moves under content/, whose folders stay as they are.
    let dirs_now = (side == Top::Static).then(|| load_dirs(site));
    let dirs = dirs.or(dirs_now.as_ref());
    // (source, place relative to its top folder after the move, its own draft, from static/).
    let pages: Vec<(PathBuf, PathBuf, bool, bool)> = site
        .pages
        .iter()
        .map(|p| {
            let source = p
                .source
                .strip_prefix(root)
                .unwrap_or(&p.source)
                .to_path_buf();
            let after = moved
                .iter()
                .find(|m| m.source == source)
                .map_or_else(|| source.clone(), |m| m.dest.clone());
            let own = routed
                .get(&source)
                .map_or(p.front_matter.draft, |(_, draft)| *draft);
            let rel: PathBuf = after.components().skip(1).collect();
            (source, rel, own, p.from_static)
        })
        .collect();
    let by_index: HashSet<PathBuf> = pages
        .iter()
        .filter(|(_, rel, own, from_static)| {
            *own && !from_static && rel.file_name().is_some_and(|n| n == "index.md")
        })
        .filter_map(|(_, rel, _, _)| rel.parent().map(Path::to_path_buf))
        .filter(|d| !d.as_os_str().is_empty())
        .collect();
    pages
        .into_iter()
        .map(|(source, rel, own, from_static)| {
            let dir = rel.parent().unwrap_or(Path::new(""));
            let drafted = own
                || (!from_static
                    && (dirs.is_some_and(|d| d.folder_drafted(dir))
                        || dir.ancestors().any(|d| by_index.contains(d))));
            (source, drafted)
        })
        .collect()
}

/// Each source link in a page, as (the page, relative to the root; the page it links to, relative to content/).
fn source_linkers(site: &Site) -> Vec<(PathBuf, PathBuf)> {
    let root = site.root.as_path();
    let math = site.config.markdown.math;
    let mut out = Vec::new();
    for page in site
        .pages
        .iter()
        .filter(|p| p.kind == PageKind::Markdown && !p.from_static)
    {
        let Ok(text) = fs::read_to_string(&page.source) else {
            continue;
        };
        let Ok(spans) = linkspan::dests(&text, Shape::Page, math) else {
            continue;
        };
        let rel = page
            .source
            .strip_prefix(root)
            .unwrap_or(&page.source)
            .to_path_buf();
        for span in spans {
            let url = match span.kind {
                DestKind::HtmlAttr => splice::unescape(&span.url),
                DestKind::UnusedReference => continue,
                _ => span.url.clone(),
            };
            let Some(Ok(link)) = links::parse_source_link(&url) else {
                continue;
            };
            if span.kind == DestKind::HtmlAttr && !link.rooted {
                continue;
            }
            let base = match link.rooted {
                true => Vec::new(),
                false => page.rel.parent().map(segments).unwrap_or_default(),
            };
            if let Some(target) = joined(&base, &link.path) {
                out.push((rel.clone(), target.iter().collect()));
            }
        }
    }
    // An include's source links are rooted, and count as a published page's, since any page may include it.
    for (path, shape, _) in link_files(site) {
        if shape != Shape::Include {
            continue;
        }
        let Ok(text) = fs::read_to_string(root.join(&path)) else {
            continue;
        };
        let Ok(spans) = linkspan::dests(&text, Shape::Include, math) else {
            continue;
        };
        for span in spans.iter().filter(|s| s.kind != DestKind::UnusedReference) {
            let url = match span.kind {
                DestKind::HtmlAttr => splice::unescape(&span.url),
                _ => span.url.clone(),
            };
            if let Some(Ok(link)) = links::parse_source_link(&url)
                && link.rooted
                && let Some(target) = joined(&[], &link.path)
            {
                out.push((path.clone(), target.iter().collect()));
            }
        }
    }
    out
}

/// What a `generate` file's place gives the tokens of its pages' address patterns: its name without a date prefix,
/// its folder relative to `content/`, and its title and date when they stand for every item's.
struct Place<'a> {
    filename: &'a str,
    title: Option<&'a str>,
    date: Option<Option<&'a str>>,
    dir: &'a Path,
}

impl Place<'_> {
    /// What the patterns read for the generated page `d` at this place.
    fn facts<'a>(&'a self, d: &'a Page) -> Facts<'a> {
        Facts {
            slug: &d.slug,
            filename: self.filename,
            title: self.title.unwrap_or(&d.front_matter.title),
            date: self.date.unwrap_or(d.front_matter.date.as_deref()),
            rel_dir: self.dir,
            categories: None,
            number: None,
        }
    }
}

/// What a moved `generate` file's `generate.prev_address` becomes: the whole list, the patterns appended to it, and
/// each pattern written again in its frozen form, as (as it was, as it becomes).
struct FrozenPatterns {
    list: Vec<String>,
    added: Vec<String>,
    replaced: Vec<(String, String)>,
}

/// The `generate.prev_address` that keeps every address the pages of the `generate` file `page` have now, its own
/// and each redirect its patterns give, once it is `placed` at `rel_after` (relative to `content/`): `None` when every
/// one stays as it is. A pattern whose redirects the move would change is written again in its frozen form, and the
/// address pattern's frozen form is added when a page's address would change with no redirect from it; each frozen
/// form is checked by expanding it for every item at the new place.
fn frozen_patterns(
    site: &Site,
    page: &Page,
    placed: &Routed,
    rel_after: &Path,
) -> Result<Option<FrozenPatterns>, MoveProblem> {
    let Some(spec) = placed.generator.as_deref() else {
        return Ok(None);
    };
    // A pattern that doesn't parse is reported at load.
    let Ok(address) = Pattern::parse(&spec.address) else {
        return Ok(None);
    };
    let written: Vec<String> = spec
        .prev_address
        .iter()
        .flatten()
        .map(|p| p.to_string())
        .collect();
    let parsed: Vec<Option<Pattern>> = written.iter().map(|w| Pattern::parse(w).ok()).collect();
    // Without `generate.title` or `generate.date`, the file's own title or date is every item's.
    let (title_fixed, date_fixed) = (spec.title.is_none(), spec.date.is_none());
    let (dir_before, dir_after) = (
        page.rel.parent().unwrap_or(Path::new("")),
        rel_after.parent().unwrap_or(Path::new("")),
    );
    let place_before = Place {
        filename: &page.slug,
        title: title_fixed.then_some(page.front_matter.title.as_str()),
        date: date_fixed.then_some(page.front_matter.date.as_deref()),
        dir: dir_before,
    };
    let place_after = Place {
        filename: &placed.placed.slug,
        title: title_fixed.then_some(placed.front_matter.title.as_str()),
        date: date_fixed.then_some(placed.front_matter.date.as_deref()),
        dir: dir_after,
    };
    let file_of = |pattern: &Pattern, facts: &Facts| -> Option<(PathBuf, String)> {
        let route = route_for_address(&pattern.expand(facts).ok()?);
        check_file_names(&route.file).ok()?;
        Some((route.file, route.url))
    };
    // Each item's page that is made at the new place too; one that isn't is an expansion error of its own.
    let made: Vec<&Page> = site
        .pages
        .iter()
        .filter(|p| p.source == page.source && p.instance.is_some())
        .filter(|d| file_of(&address, &place_after.facts(d)).is_some())
        .collect();
    let Some(first) = made.first() else {
        return Ok(None);
    };
    // Whether `file` is the page's at the new place, or redirects to it under `patterns`.
    let covered = |d: &Page, file: &Path, patterns: &[Option<Pattern>]| {
        let facts = place_after.facts(d);
        std::iter::once(&address)
            .chain(patterns.iter().flatten())
            .any(|p| file_of(p, &facts).is_some_and(|(f, _)| f == file))
    };
    // Each address a page has now that should still reach it, as (file, URL): its own, and each redirect.
    let now = |d: &Page| -> Vec<(PathBuf, String)> {
        let facts = place_before.facts(d);
        std::iter::once((d.route.file.clone(), d.route.url.clone()))
            .chain(
                parsed
                    .iter()
                    .flatten()
                    .filter_map(|p| file_of(p, &facts))
                    .filter(|(f, _)| *f != d.route.file),
            )
            .collect()
    };
    let freeze = |p: &Pattern| p.frozen(&place_before.facts(first), title_fixed, date_fixed);
    let mut list = written.clone();
    let mut list_parsed = parsed.clone();
    let mut added: Vec<String> = Vec::new();
    let mut replaced: Vec<(String, String)> = Vec::new();
    // Why a frozen form can't stand for its pattern, for the problem if a page still loses an address.
    let mut why: Option<String> = None;
    let mut take = |frozen: Result<String, String>,
                    at: Option<usize>,
                    list: &mut Vec<String>,
                    parsed: &mut Vec<Option<Pattern>>| {
        let frozen = match frozen {
            Ok(f) => f,
            Err(e) => {
                why.get_or_insert(e);
                return;
            }
        };
        let read = match Pattern::parse(&frozen) {
            Ok(p) => Some(p),
            Err(e) => {
                why.get_or_insert(format!(
                    "its previous address pattern would be `{frozen}`, which doesn't read as written: {e}"
                ));
                None
            }
        };
        // A frozen form already in the list redirects every page the pattern did, from the same addresses, so the
        // pattern can stay: what it makes at the new place is checked with every other address after the move.
        if list.contains(&frozen) {
            return;
        }
        match at {
            Some(i) => {
                let prev = std::mem::replace(&mut list[i], frozen.clone());
                parsed[i] = read;
                replaced.push((prev, frozen));
            }
            None => {
                list.push(frozen.clone());
                parsed.push(read);
                added.push(frozen);
            }
        }
    };
    for (i, pattern) in parsed.iter().enumerate() {
        let Some(pattern) = pattern else {
            continue;
        };
        let lost = made.iter().any(|d| {
            file_of(pattern, &place_before.facts(d))
                .is_some_and(|(f, _)| f != d.route.file && !covered(d, &f, &list_parsed))
        });
        if lost {
            take(freeze(pattern), Some(i), &mut list, &mut list_parsed);
        }
    }
    if made
        .iter()
        .any(|d| !covered(d, &d.route.file, &list_parsed))
    {
        take(freeze(&address), None, &mut list, &mut list_parsed);
    }
    for d in &made {
        for (file, prev) in now(d) {
            if !covered(d, &file, &list_parsed) {
                let url =
                    file_of(&address, &place_after.facts(d)).map_or_else(String::new, |(_, u)| u);
                let why = why.unwrap_or_else(|| {
                    "no previous address pattern `mv` can add gives it again".to_string()
                });
                return Err(MoveProblem::Unredirected {
                    file: page
                        .source
                        .strip_prefix(&site.root)
                        .unwrap_or(&page.source)
                        .to_path_buf(),
                    prev,
                    url,
                    reason: format!("{why}; {MOVE_BY_HAND}"),
                });
            }
        }
    }
    Ok((list != written).then_some(FrozenPatterns {
        list,
        added,
        replaced,
    }))
}

/// The collections after a move under `content/`: their definitions, and the config that sets them up.
struct CollectionsAfter<'a> {
    defs: &'a crate::collections::Defs,
    config: &'a config::Config,
}

/// What checking the site as it would be after the move finds that the site doesn't have now: the errors of the
/// build's collision and redirect checks and of making the pages of `generate` and `paginate` files, a problem for
/// each file whose pages would lose an address, and a note for each paginated file whose numbered pages move with no
/// redirect, and the previous and new address of each generated or numbered page whose address the move changes.
fn moved_site_errors(
    site: &Site,
    moved: &[Moved],
    routed: &HashMap<PathBuf, (Routed, bool)>,
    drafted: &HashMap<PathBuf, bool>,
    renames: &[(PathBuf, PathBuf)],
    collections: Option<CollectionsAfter>,
) -> (Vec<Error>, Derived) {
    let root = site.root.as_path();
    let Ok(mut after) = Site::load(root) else {
        return (Vec::new(), Derived::default());
    };
    // The pages made from a file are made again from its own page once that is placed, as the next load makes them,
    // whenever the site has a file that makes pages before or after the move, even one that makes none now, such as a
    // `generate` file over an empty collection or a list that fills one page.
    let makes_pages = |p: &Page| p.generator.is_some() || p.paginate.is_some();
    let mut made_now = after.pages.iter().any(makes_pages);
    after.pages.retain(|p| !p.is_derived());
    for page in &mut after.pages {
        let rel = page
            .source
            .strip_prefix(root)
            .unwrap_or(&page.source)
            .to_path_buf();
        if let Some(&draft) = drafted.get(&rel) {
            page.draft_excluded = draft;
        }
        let Some(m) = moved.iter().find(|m| m.source == rel) else {
            continue;
        };
        let Some((r, _)) = routed.get(&rel) else {
            continue;
        };
        page.source = root.join(&m.dest);
        page.rel = m.dest.components().skip(1).collect();
        page.front_matter = r.front_matter.clone();
        // The early parse keeps a print of the front matter it was made beside; a copy starts without one.
        page.pre_block = page.pre_block.as_deref().map(|p| Arc::new(p.clone()));
        page.front_matter_sources = Arc::new(r.sources.clone());
        page.generator = r.generator.clone();
        page.paginate = r.paginate.clone();
        page.slug = r.placed.slug.clone();
        page.dated = r.placed.dated;
        page.route = r.placed.route.clone();
        page.redirects = r.placed.redirects.clone();
        made_now |= makes_pages(page);
    }
    // Every page's collections at its new place, and the collections they make, which a `generate` or `paginate`
    // file over a collection takes its items from; nothing else reads them here.
    if made_now && let Some(c) = &collections {
        for page in &mut after.pages {
            page.memberships = Default::default();
        }
        c.defs.assign(&mut after.pages, c.config, &|_| false);
        after.collections = Arc::new(c.defs.clone());
        after.config = c.config.clone();
    }
    let mut made_errors = Vec::new();
    if made_now {
        // A page's terms follow its place, as a page directly under `content/` carries none, and so may its fields,
        // from a `_dir.toml` there. Gathered again whenever the site declares a taxonomy, even with no file over one,
        // as the loaded terms point at the pages as the load made them, which the pages here no longer are.
        if !after.config.taxonomies.is_empty() {
            let (taxonomies, errors) =
                crate::taxonomy::gather(root, &after.pages, &[], &after.config);
            after.taxonomies = taxonomies;
            // A moved page's fields name the `_dir.toml` that sets them where it is now, so each error names the file
            // where it will be, as the site's own errors are written to compare with them.
            made_errors.extend(errors.into_iter().map(|mut e| {
                if let Ok(rel) = e.path.strip_prefix(root) {
                    e.path = root.join(renamed(renames, rel));
                }
                (e, None)
            }));
        }
        let pages = std::mem::take(&mut after.pages);
        after.pages = crate::generate::expand_all_marked(
            pages,
            &after.data,
            &after.collections,
            &after.config,
            &after.taxonomies,
            &mut made_errors,
        );
        after.taxonomies.reindex(&after.pages);
        made_errors.extend(
            after
                .taxonomies
                .link(root, &after.pages)
                .into_iter()
                .map(|e| (e, None)),
        );
    }
    for m in moved {
        let under = |p: &Path| p.components().skip(1).collect::<PathBuf>();
        let (prev, new) = (under(&m.source), under(&m.dest));
        match m.kind {
            MovedKind::Static => {
                for f in &mut after.static_files {
                    if *f == prev {
                        *f = new.clone();
                    }
                }
            }
            MovedKind::Asset => {
                for (f, _) in &mut after.content_assets {
                    if *f == prev {
                        *f = new.clone();
                    }
                }
            }
            _ => {}
        }
    }
    // With and without drafts, since a move mustn't break `--drafts` builds either.
    let errors = |site: &Site| -> Vec<Error> {
        let mut out: Vec<Error> = Vec::new();
        for drafts in [false, true] {
            let pages: Vec<&Page> = site
                .pages
                .iter()
                .filter(|p| drafts || !p.draft_excluded)
                .collect();
            let (redirects, errors) = redirects::collect(&pages);
            let collisions = site.check_collisions(&pages, drafts, &redirects).0;
            for e in errors.into_iter().chain(collisions) {
                if !out.iter().any(|o| o.to_string() == e.to_string()) {
                    out.push(e);
                }
            }
        }
        out
    };
    // The current site's errors, with each moved path written as it will be, so one it has already isn't new; its
    // taxonomy errors among them, as gathering the moved site's terms finds them again.
    let moved_paths = MovedPaths::new(root, renames);
    // The error's own path by whole components, and each file its message names by its exact path.
    let as_after = |e: &Error| {
        let mut e = e.clone();
        if let Ok(rel) = e.path.strip_prefix(root) {
            e.path = root.join(renamed(renames, rel));
        }
        let message = e.kind.to_string();
        let text = e.to_string();
        match text.strip_suffix(&message) {
            Some(head) => format!("{head}{}", moved_paths.apply(&message)),
            None => text,
        }
    };
    let before: HashSet<String> = errors(site)
        .iter()
        .chain(
            site.load_errors
                .iter()
                .filter(|e| made_pages_error(site, e) || matches!(e.kind, ErrorKind::Taxonomy(_))),
        )
        .map(as_after)
        .collect();
    let mut new_errors: Vec<MarkedError> = Vec::new();
    for (e, unmade) in made_errors
        .into_iter()
        .chain(errors(&after).into_iter().map(|e| (e, None)))
    {
        if !before.contains(&e.to_string())
            && !new_errors
                .iter()
                .any(|(n, _)| n.to_string() == e.to_string())
        {
            new_errors.push((e, unmade));
        }
    }
    let derived = derived_after(site, &after, renames, &new_errors);
    (new_errors.into_iter().map(|(e, _)| e).collect(), derived)
}

/// Whether `page`, made from one item of a `generate` file's source before the move, was made from `item`, as the
/// moved site names it.
fn is_item(page: &Page, item: &UnmadeItem, root: &Path, renames: &[(PathBuf, PathBuf)]) -> bool {
    let Some(instance) = page.instance.as_deref() else {
        return false;
    };
    match (item, &instance.item) {
        (UnmadeItem::Member(after), InstanceItem::Member(member)) => {
            let member = member.strip_prefix(root).unwrap_or(member);
            *after == root.join(renamed(renames, member))
        }
        (UnmadeItem::Key(key), InstanceItem::Data(_)) => instance
            .key
            .read_lock::<rhai::ImmutableString>()
            .is_some_and(|k| k.as_str() == &**key),
        (UnmadeItem::Index(i), InstanceItem::Data(_)) => instance
            .key
            .as_int()
            .is_ok_and(|k| usize::try_from(k).is_ok_and(|k| k == *i)),
        _ => false,
    }
}

/// What `derived_after` finds.
#[derive(Default)]
struct Derived {
    problems: Vec<MoveProblem>,
    notes: Vec<Note>,
    /// The previous and new address of each generated or numbered page whose address changes, and whether a
    /// redirect goes from the previous one to the new.
    urls: Vec<(String, String, bool)>,
}

/// A problem for each file of `site` whose pages, in `after`, the site after `renames`, lose an address they have
/// now, their own or one that redirects to them, with no redirect from it: a `generate` file's pages, moved or not,
/// such as a page that a renamed collection member gives another slug, and a numbered page under the default
/// pagination address. A `generate` file's page that `after` doesn't make is a problem too, unless `errors`, the new
/// errors, say why. A numbered page under a file's own `paginate.address` takes no redirects, as the build gives it
/// none, so its file gets a note listing each such page's previous and new address instead; one that `after` doesn't
/// have is one the list no longer fills, as removing an item would leave it, and gets a note only when it has
/// redirects, which go with it. It also gives the previous and new address of each page whose address changes.
fn derived_after(
    site: &Site,
    after: &Site,
    renames: &[(PathBuf, PathBuf)],
    errors: &[MarkedError],
) -> Derived {
    let root = site.root.as_path();
    let made_after: HashMap<PageKeyRef<'_>, &Page> = after
        .pages
        .iter()
        .filter(|p| p.is_derived())
        .map(|p| (p.key(), p))
        .collect();
    // A collection member's page, by its file and its member's file, which a move of the member can rename.
    let member_of = |p: &Page| match p.instance.as_deref().map(|i| &i.item) {
        Some(InstanceItem::Member(member)) => Some(member.clone()),
        _ => None,
    };
    let by_member: HashMap<(&Path, PathBuf), &Page> = after
        .pages
        .iter()
        .filter_map(|p| Some(((p.source.as_path(), member_of(p)?), p)))
        .collect();
    // The files a page whose address changes with no redirect is reported for already, as a file's pages are next
    // to each other.
    let mut reported: HashSet<&Path> = HashSet::new();
    // Each paginated file's numbered pages that move with no redirect, as (file after the move, [(previous, new)]).
    let mut unnumbered: Vec<(PathBuf, Vec<(String, String)>)> = Vec::new();
    // A note for each numbered page that is no longer made whose redirects go with it.
    let mut gone: Vec<Note> = Vec::new();
    let mut urls: Vec<(String, String, bool)> = Vec::new();
    let mut out: Vec<MoveProblem> = Vec::new();
    for page in site.pages.iter().filter(|p| p.is_derived()) {
        let file = page.source.strip_prefix(root).unwrap_or(&page.source);
        let file_after = renamed(renames, file);
        let dest = root.join(&file_after);
        let found = made_after
            .get(&PageKeyRef {
                source: &dest,
                instance: page.key().instance,
            })
            .or_else(|| {
                let member = member_of(page)?;
                let member = member.strip_prefix(root).unwrap_or(&member);
                by_member.get(&(dest.as_path(), root.join(renamed(renames, member))))
            });
        let Some(now) = found else {
            let redirects: Vec<&str> = page
                .redirects
                .as_deref()
                .into_iter()
                .flat_map(|r| r.aliases.iter().chain(&r.prev))
                .map(|a| &**a)
                .collect();
            // A numbered page, a file's own or an item's, follows its page 1.
            if let Some(pager) = page.pager.as_ref().filter(|p| p.number > NonZeroU32::MIN) {
                // A numbered page the list no longer fills isn't a problem, as removing an item would leave it, but
                // the redirects to it go with it.
                if !redirects.is_empty() {
                    let redirects: Vec<String> =
                        redirects.iter().map(|a| format!("`{a}`")).collect();
                    gone.push(Note {
                        file: file_after.clone(),
                        line: 1,
                        text: format!(
                            "page {} (`{}`) is no longer made, so its redirects go away: {}",
                            pager.number,
                            page.route.url,
                            redirects.join(", ")
                        ),
                    });
                }
                continue;
            }
            // An error on one page explains only that page, and one on an item that made no page only that item's
            // page; one on neither means the file made none.
            let instance = page.key().instance;
            let explained = errors.iter().any(|(e, unmade)| {
                e.path == dest
                    && match (e.instance.as_deref(), unmade) {
                        (Some(i), _) => Some(i.borrowed()) == instance,
                        (None, Some(item)) => is_item(page, item, root, renames),
                        (None, None) => true,
                    }
            });
            let term = match page.instance.as_deref().map(|i| &i.item) {
                Some(InstanceItem::Term { taxonomy, slug }) => Some((taxonomy, slug)),
                _ => None,
            };
            if let (Some((taxonomy, slug)), false) = (term, explained) {
                // A term with no page left to carry it is gone, so its page can't be kept by moving files by hand.
                // It is named as its pages write it.
                let name = site
                    .taxonomies
                    .terms(taxonomy)
                    .ok()
                    .and_then(|terms| {
                        let i = terms.binary_search_by(|t| t.slug.as_str().cmp(slug)).ok()?;
                        Some(terms[i].name.clone())
                    })
                    .unwrap_or_else(|| slug.to_string());
                let listed = out.iter_mut().find_map(|p| match p {
                    MoveProblem::LostTermPage {
                        file: f,
                        terms,
                        prev,
                        ..
                    } if f == file => Some((terms, prev)),
                    _ => None,
                });
                match listed {
                    Some((terms, prev)) => {
                        terms.push(name);
                        prev.push(page.route.url.clone());
                    }
                    None => out.push(MoveProblem::LostTermPage {
                        file: file.to_path_buf(),
                        taxonomy: taxonomy.to_string(),
                        terms: vec![name],
                        prev: vec![page.route.url.clone()],
                    }),
                }
            } else if page.instance.is_some() && !explained {
                // Each page lost is named, in one problem for its file.
                let listed = out.iter_mut().find_map(|p| match p {
                    MoveProblem::LostPage { file: f, prev } if f == file => Some(prev),
                    _ => None,
                });
                match listed {
                    Some(prev) => prev.push(page.route.url.clone()),
                    None => out.push(MoveProblem::LostPage {
                        file: file.to_path_buf(),
                        prev: vec![page.route.url.clone()],
                    }),
                }
            }
            continue;
        };
        if reported.contains(page.source.as_path()) {
            continue;
        }
        let reaches = |address: &str| {
            let file = route_for_address(address).file;
            same_file(&file, &now.route.file)
                || now.redirects.as_deref().is_some_and(|r| {
                    r.aliases
                        .iter()
                        .chain(&r.prev)
                        .any(|a| same_file(&route_for_address(a).file, &file))
                })
        };
        let kept_own = same_file(&page.route.file, &now.route.file) || reaches(&page.route.url);
        let own_numbering = page
            .pager
            .as_ref()
            .is_some_and(|p| p.set.spec.address.is_some());
        if page.route.url != now.route.url {
            // A numbered page under its file's own `paginate.address` gets no redirect from the build.
            let redirected = kept_own || !own_numbering;
            urls.push((page.route.url.clone(), now.route.url.clone(), redirected));
        }
        let lost = std::iter::once(&page.route.url)
            .filter(|_| !kept_own)
            .cloned()
            .chain(
                page.redirects
                    .as_deref()
                    .into_iter()
                    .flat_map(|r| r.aliases.iter().chain(&r.prev))
                    .filter(|a| !reaches(a))
                    .map(|a| a.to_string()),
            )
            .next();
        let Some(prev) = lost else {
            continue;
        };
        if own_numbering && prev == page.route.url {
            match unnumbered.iter_mut().find(|(f, _)| *f == file_after) {
                Some((_, pages)) => pages.push((prev, now.route.url.clone())),
                None => unnumbered.push((file_after, vec![(prev, now.route.url.clone())])),
            }
            continue;
        }
        let reason = match dest == page.source {
            true => format!(
                "`mv` adds previous address patterns only to a file it moves; {MOVE_BY_HAND}"
            ),
            false => format!("`mv` can't add a redirect for it; {MOVE_BY_HAND}"),
        };
        reported.insert(&page.source);
        out.push(MoveProblem::Unredirected {
            file: file.to_path_buf(),
            prev,
            url: now.route.url.clone(),
            reason,
        });
    }
    let notes = unnumbered
        .into_iter()
        .map(|(file, pages)| {
            let pages: Vec<String> = pages
                .iter()
                .map(|(prev, url)| format!("`{prev}` to `{url}`"))
                .collect();
            Note {
                file,
                line: 1,
                text: format!(
                    "has its own `paginate.address`, so only page 1 gets a redirect; pages 2 onwards move with \
                     none: {}",
                    pages.join(", ")
                ),
            }
        })
        .chain(gone)
        .collect();
    Derived {
        problems: out,
        notes,
        urls,
    }
}

/// Every file a move renames, by the exact paths an error's message names it by, which are files, never folders: the
/// source of each page it names, under the root; the other `generate` file over a taxonomy, under the site; and a
/// collection member a `generate` file's error names, under `content/` and in backticks.
struct MovedPaths {
    list: Vec<MovedPath>,
}

struct MovedPath {
    from: String,
    to: String,
    /// The paths of the entries beside the file whose names run on from its own, such as `a.md2` beside `a.md` or
    /// `notes 2` beside `notes`, written as `from` is, which a mention of `from` mustn't be the start of.
    longer: Vec<String>,
    /// Written under the site, as `content/a.md`, so never right after a separator.
    under_site: bool,
}

impl MovedPaths {
    /// Each file `renames` moves, the files under a moved folder included, as it is now and as it will be.
    fn new(root: &Path, renames: &[(PathBuf, PathBuf)]) -> Self {
        let mut list = Vec::new();
        // The names in each folder a moved file is in, read once however many of its files move.
        let mut listed: HashMap<PathBuf, Vec<String>> = HashMap::new();
        for (from, dest) in renames {
            let source = root.join(from);
            let inside: Vec<PathBuf> = if source.is_dir() {
                walkdir::WalkDir::new(&source)
                    .into_iter()
                    .filter_map(Result::ok)
                    .filter(|e| !e.file_type().is_dir())
                    .filter_map(|e| Some(e.path().strip_prefix(&source).ok()?.to_path_buf()))
                    .collect()
            } else {
                vec![PathBuf::new()]
            };
            for rest in inside {
                // Joining an empty path would add a separator.
                let (prev, new) = match rest.as_os_str().is_empty() {
                    true => (from.clone(), dest.clone()),
                    false => (from.join(&rest), dest.join(&rest)),
                };
                let (Some(parent), Some(name)) = (prev.parent(), prev.file_name()) else {
                    continue;
                };
                let name = name.to_string_lossy();
                let names = listed.entry(parent.to_path_buf()).or_insert_with(|| {
                    fs::read_dir(root.join(parent))
                        .into_iter()
                        .flatten()
                        .filter_map(Result::ok)
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect()
                });
                let beside: Vec<PathBuf> = names
                    .iter()
                    .filter(|n| n.len() > name.len() && n.starts_with(&*name))
                    .map(|n| parent.join(n))
                    .collect();
                let absolute = |p: &Path| root.join(p).display().to_string();
                list.push(MovedPath {
                    from: absolute(&prev),
                    to: absolute(&new),
                    longer: beside.iter().map(|p| absolute(p)).collect(),
                    under_site: false,
                });
                list.push(MovedPath {
                    from: slashed(&prev),
                    to: slashed(&new),
                    longer: beside.iter().map(|p| slashed(p)).collect(),
                    under_site: true,
                });
                // Quoted on both sides, so it can't be the start or the tail of another path.
                let in_content = |p: &Path| {
                    let rel = p.strip_prefix("content").ok()?;
                    Some(format!("`{}`", slashed(rel)))
                };
                if let (Some(from), Some(to)) = (in_content(&prev), in_content(&new)) {
                    list.push(MovedPath {
                        from,
                        to,
                        longer: Vec::new(),
                        under_site: false,
                    });
                }
            }
        }
        MovedPaths { list }
    }

    /// `text` with each exact mention of a moved file written as it will be, in one pass from the left, the longest
    /// path that matches at a place winning, so no path written is read again. A mention that is the start of a
    /// longer name beside the file, or, for a path under the site, that follows a separator, isn't one.
    fn apply(&self, text: &str) -> String {
        if !self.list.iter().any(|p| text.contains(&p.from)) {
            return text.to_string();
        }
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        while let Some(c) = text[at..].chars().next() {
            let rest = &text[at..];
            let after_separator = text[..at].ends_with(['/', '\\']);
            let found = self
                .list
                .iter()
                .filter(|p| {
                    rest.starts_with(&p.from)
                        && !p.longer.iter().any(|l| rest.starts_with(l.as_str()))
                        && !(p.under_site && after_separator)
                })
                .max_by_key(|p| p.from.len());
            match found {
                Some(p) => {
                    out.push_str(&p.to);
                    at += p.from.len();
                }
                None => {
                    out.push(c);
                    at += c.len_utf8();
                }
            }
        }
        out
    }
}

/// Where `path` (relative to the root) is after `renames`, each of which carries what's under it.
fn renamed(renames: &[(PathBuf, PathBuf)], path: &Path) -> PathBuf {
    for (from, dest) in renames {
        match path.strip_prefix(from) {
            Ok(rest) if rest.as_os_str().is_empty() => return dest.clone(),
            Ok(rest) => return dest.join(rest),
            Err(_) => {}
        }
    }
    path.to_path_buf()
}

/// Each relative `url()` and `@import` in a stylesheet under static/ or content/ whose file the move would stop
/// reaching: the file moves, or the stylesheet does, and not together. `mv` doesn't rewrite stylesheets.
fn css_references(site: &Site, renames: &[(PathBuf, PathBuf)]) -> Vec<MoveProblem> {
    let root = site.root.as_path();
    let mut problems = Vec::new();
    for dir in ["static", "content"] {
        for entry in walkdir::WalkDir::new(root.join(dir))
            .sort_by_file_name()
            .into_iter()
            .filter_entry(site.config.ignore.keeps(root))
            .filter_map(Result::ok)
            .filter(|e| e.path().is_file())
        {
            let css = entry
                .path()
                .strip_prefix(root)
                .unwrap_or(entry.path())
                .to_path_buf();
            if !css
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("css"))
            {
                continue;
            }
            let Ok(text) = fs::read_to_string(entry.path()) else {
                continue;
            };
            let dir_now = css.parent().unwrap_or(Path::new(""));
            let css_after = renamed(renames, &css);
            let dir_after = css_after.parent().unwrap_or(Path::new(""));
            for (at, value) in css_urls(&text) {
                if value.is_empty() || value.starts_with(['/', '#']) || links::has_scheme(value) {
                    continue;
                }
                let path =
                    links::percent_decode(&value[..value.find(['?', '#']).unwrap_or(value.len())]);
                let Some(target) = norm(&dir_now.join(&path)) else {
                    continue;
                };
                if !root.join(&target).is_file() {
                    continue;
                }
                if norm(&dir_after.join(&path)) != Some(renamed(renames, &target)) {
                    problems.push(MoveProblem::StaticReference {
                        file: css.clone(),
                        line: text[..at].matches('\n').count() + 1,
                        text: value.to_string(),
                    });
                }
            }
        }
    }
    problems
}

/// Each `url(…)` value and `@import "…"` name in a stylesheet, outside comments, with where it starts.
/// The index of the `)` closing a parenthesis opened just before `from`, skipping strings, or the text's end.
fn paren_end(text: &str, from: usize) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 1;
    let mut i = from;
    while i < bytes.len() {
        match bytes[i] {
            q @ (b'"' | b'\'') => {
                i = text[i + 1..]
                    .find(char::from(q))
                    .map_or(bytes.len(), |e| i + 1 + e);
            }
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

/// Whether `bytes` starts with `prefix`, ignoring ASCII case.
fn starts_ascii(bytes: &[u8], prefix: &[u8]) -> bool {
    bytes.len() >= prefix.len() && bytes[..prefix.len()].eq_ignore_ascii_case(prefix)
}

fn css_urls(text: &str) -> Vec<(usize, &str)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    // Where the `image-set(` being read ends; a string inside it is a URL.
    let mut set_end = 0;
    while i < bytes.len() {
        // A string's text is no `url(`, except in `image-set(`.
        if let Some(&q @ (b'"' | b'\'')) = bytes.get(i)
            && !text[..i]
                .trim_end()
                .to_ascii_lowercase()
                .ends_with("@import")
        {
            let end = text[i + 1..]
                .find(char::from(q))
                .map_or(bytes.len(), |e| i + 1 + e);
            if i < set_end {
                out.push((i + 1, text[i + 1..end].trim()));
            }
            i = end + 1;
            continue;
        }
        if starts_ascii(&bytes[i..], b"image-set(") {
            set_end = paren_end(text, i + 10);
            i += 10;
            continue;
        }
        if bytes[i..].starts_with(b"/*") {
            i = text[i + 2..]
                .find("*/")
                .map_or(bytes.len(), |e| i + 2 + e + 2);
            continue;
        }
        let rest = &text[i..];
        let value_at = if starts_ascii(&bytes[i..], b"url(") {
            Some(i + 4)
        } else if starts_ascii(&bytes[i..], b"@import") {
            let after = i + 7 + (text[i + 7..].len() - text[i + 7..].trim_start().len());
            match bytes.get(after) {
                Some(b'"' | b'\'') => Some(after),
                _ => None,
            }
        } else {
            None
        };
        let Some(mut start) = value_at else {
            i += rest.chars().next().map_or(1, char::len_utf8);
            continue;
        };
        while bytes.get(start).is_some_and(u8::is_ascii_whitespace) {
            start += 1;
        }
        let (start, end) = match bytes.get(start) {
            Some(&q @ (b'"' | b'\'')) => {
                let end = text[start + 1..]
                    .find(char::from(q))
                    .map_or(bytes.len(), |e| start + 1 + e);
                (start + 1, end)
            }
            _ => {
                let end = text[start..].find(')').map_or(bytes.len(), |e| start + e);
                (start, end)
            }
        };
        out.push((start, text[start..end].trim()));
        i = end.max(i + 1);
    }
    out
}

/// Why applying a plan failed. Only [`ApplyError::Place`], and an [`ApplyError::Rename`] whose undoing failed, leave
/// anything changed, and they say what.
#[derive(Debug, thiserror::Error)]
pub enum ApplyError {
    #[error("the move has problems, so nothing was changed")]
    HasProblems,
    #[error(
        "`{}` {reason} since the move was planned, so nothing was changed; run `mv` again",
        slashed(path)
    )]
    Changed { path: PathBuf, reason: String },
    #[error(
        "`{STAGE}` is already there, from an earlier `mv`, so nothing was changed; look in it, then remove it"
    )]
    StageExists,
    #[error(
        "couldn't stage the edit to `{}`: {source}; nothing was changed",
        slashed(path)
    )]
    Stage {
        path: PathBuf,
        source: std::io::Error,
    },
    /// A rename failed. The renames before it and the folders made for them are undone; `left` and `folders` are
    /// what couldn't be, and `staged` says the edited files are still in [`STAGE`], as they are while any rename is left.
    #[error(
        "renaming `{}` to `{}` failed: {source}; {}",
        slashed(from),
        slashed(to),
        not_undone(left, folders, *staged)
    )]
    Rename {
        from: PathBuf,
        to: PathBuf,
        source: std::io::Error,
        left: Vec<(PathBuf, PathBuf)>,
        folders: Vec<PathBuf>,
        staged: bool,
    },
    /// Every rename was done, but some edited files couldn't be put in place: each is `(file, staged, error)`, with
    /// its edited text left at `staged`. Every other edited file is in place.
    #[error(
        "every rename was done, but putting these edited files in place failed: {}; each waits in the stage as named: {}",
        failed.iter().map(|(f, _, e)| format!("`{}` ({e})", slashed(f))).collect::<Vec<_>>().join(", "),
        failed.iter().map(|(f, s, _)| format!("`{}` is `{}`", slashed(s), slashed(f))).collect::<Vec<_>>().join(", ")
    )]
    Place {
        failed: Vec<(PathBuf, PathBuf, std::io::Error)>,
    },
}

/// The end of a `Rename` error: what is left of the move, or that nothing is.
fn not_undone(left: &[(PathBuf, PathBuf)], folders: &[PathBuf], staged: bool) -> String {
    if left.is_empty() && folders.is_empty() {
        return "nothing was changed".into();
    }
    let mut parts = Vec::new();
    if !left.is_empty() {
        parts.push(format!(
            "couldn't undo the renames before it: {}",
            left.iter()
                .map(|(f, t)| format!("`{}` is still at `{}`", slashed(f), slashed(t)))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if !folders.is_empty() {
        parts.push(format!(
            "folders made for the move: {}",
            folders
                .iter()
                .map(|f| format!("`{}`", slashed(f)))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if staged {
        parts.push(format!("the edited files are in `{STAGE}`"));
    }
    parts.join("; ")
}

#[cfg(test)]
thread_local! {
    /// The steps of `apply` that fail, for tests: `rename <n>`, `undo <n>` and `place <n>`.
    static FAULTS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn with_faults<T>(steps: &[&str], f: impl FnOnce() -> T) -> T {
    FAULTS.with(|x| *x.borrow_mut() = steps.iter().map(|s| s.to_string()).collect());
    let out = f();
    FAULTS.with(|x| x.borrow_mut().clear());
    out
}

/// Fails a step a test asked to fail; otherwise nothing.
fn fault(step: impl FnOnce() -> String) -> std::io::Result<()> {
    #[cfg(test)]
    {
        let step = step();
        if FAULTS.with(|x| x.borrow().contains(&step)) {
            return Err(std::io::Error::other("injected fault"));
        }
    }
    #[cfg(not(test))]
    let _ = step;
    Ok(())
}

/// The folder under the site root where `apply` writes edited files before anything is renamed.
pub const STAGE: &str = ".reuben-mv";

impl MovePlan {
    /// Makes the move under `root`: writes every edited file into [`STAGE`] (keeping each file's permissions), then
    /// renames, then puts each edited file in its place after the move. A plan with problems is refused. A failure
    /// while staging changes nothing; one after the first rename says what was done.
    pub fn apply(&self, root: &Path) -> Result<(), ApplyError> {
        if !self.problems.is_empty() {
            return Err(ApplyError::HasProblems);
        }
        let stage = root.join(STAGE);
        let stage_rel = PathBuf::from(STAGE);
        let stage_error = |path: &Path, source| ApplyError::Stage {
            path: path.to_path_buf(),
            source,
        };
        // A stage left by an earlier run may hold the only copy of an edit, so it is never reused.
        if fs::symlink_metadata(&stage).is_ok() {
            return Err(ApplyError::StageExists);
        }
        // What was planned must still be so: each source there, each destination free, each edited file as read.
        let changed = |path: &Path, reason: &str| ApplyError::Changed {
            path: path.to_path_buf(),
            reason: reason.into(),
        };
        for (from, to) in &self.renames {
            if fs::symlink_metadata(root.join(from)).is_err() {
                return Err(changed(from, "is gone"));
            }
            // A rename that changes only case finds the source itself there.
            let case_only = same_path(from, to) && from != to;
            if !case_only && fs::symlink_metadata(root.join(to)).is_ok() {
                return Err(changed(to, "appeared"));
            }
        }
        for (path, hash) in &self.planned {
            match fs::read_to_string(root.join(path)) {
                Ok(text) if text_hash(&text) == *hash => {}
                Ok(_) => return Err(changed(path, "changed")),
                Err(_) => return Err(changed(path, "is gone or unreadable")),
            }
        }
        // Each edited file, by its path before the move, with its edits and its path after.
        let mut by_source: Vec<(&Path, &Path, Vec<&Edit>)> = Vec::new();
        for e in &self.edits {
            match by_source.iter_mut().find(|(s, _, _)| *s == e.source) {
                Some((_, _, edits)) => edits.push(e),
                None => by_source.push((&e.source, &e.file, vec![e])),
            }
        }
        fs::create_dir(&stage).map_err(|e| stage_error(&stage_rel, e))?;
        let mut staged: Vec<(PathBuf, &Path)> = Vec::new();
        for (n, (source, file, mut edits)) in by_source.into_iter().enumerate() {
            let written = (|| -> std::io::Result<PathBuf> {
                let path = root.join(source);
                let mut text = fs::read_to_string(&path)?;
                edits.sort_by_key(|e| std::cmp::Reverse(e.range.start));
                for e in edits {
                    if e.range.end > text.len()
                        || !text.is_char_boundary(e.range.start)
                        || !text.is_char_boundary(e.range.end)
                    {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "the file changed since the move was planned",
                        ));
                    }
                    text.replace_range(e.range.clone(), &e.text);
                }
                let to = stage.join(n.to_string());
                fs::write(&to, text)?;
                fs::set_permissions(&to, fs::metadata(&path)?.permissions())?;
                Ok(to)
            })();
            match written {
                Ok(to) => staged.push((to, file)),
                Err(e) => {
                    let _ = fs::remove_dir_all(&stage);
                    return Err(stage_error(source, e));
                }
            }
        }
        let mut done: Vec<(PathBuf, PathBuf)> = Vec::new();
        // The folders made for the renames, each before the folders inside it.
        let mut made: Vec<PathBuf> = Vec::new();
        for (n, (from, to)) in self.renames.iter().enumerate() {
            let renamed = (|| {
                let mut missing = Vec::new();
                let mut dir = to.parent();
                while let Some(d) = dir.filter(|d| !d.as_os_str().is_empty()) {
                    if fs::symlink_metadata(root.join(d)).is_ok() {
                        break;
                    }
                    missing.push(d.to_path_buf());
                    dir = d.parent();
                }
                for d in missing.into_iter().rev() {
                    fs::create_dir(root.join(&d))?;
                    made.push(d);
                }
                fault(|| format!("rename {n}"))?;
                fs::rename(root.join(from), root.join(to))
            })();
            if let Err(source) = renamed {
                // Undo, latest first, so the site is as it was.
                let left: Vec<(PathBuf, PathBuf)> = done
                    .iter()
                    .enumerate()
                    .rev()
                    .filter(|(i, (from, to))| {
                        fault(|| format!("undo {i}"))
                            .and_then(|()| fs::rename(root.join(to), root.join(from)))
                            .is_err()
                    })
                    .map(|(_, r)| r.clone())
                    .collect();
                let folders: Vec<PathBuf> = made
                    .iter()
                    .rev()
                    .filter(|d| fs::remove_dir(root.join(d)).is_err())
                    .cloned()
                    .collect();
                // The staged edits are needed only while a rename is left.
                let staged = !left.is_empty();
                if !staged {
                    let _ = fs::remove_dir_all(&stage);
                }
                return Err(ApplyError::Rename {
                    from: from.clone(),
                    to: to.clone(),
                    source,
                    left,
                    folders,
                    staged,
                });
            }
            done.push((from.clone(), to.clone()));
        }
        // Each file that can be placed is, so one failure leaves no other link unrewritten.
        let mut failed = Vec::new();
        for (n, (staged, file)) in staged.into_iter().enumerate() {
            let placed =
                fault(|| format!("place {n}")).and_then(|()| fs::rename(&staged, root.join(file)));
            if let Err(e) = placed {
                let rel = staged.strip_prefix(root).unwrap_or(&staged).to_path_buf();
                failed.push((file.to_path_buf(), rel, e));
            }
        }
        if !failed.is_empty() {
            return Err(ApplyError::Place { failed });
        }
        let _ = fs::remove_dir(&stage);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_fs::TempDir;
    use assert_fs::prelude::*;

    /// A moved file is named again only by its exact path, wherever it ends in a message, never a longer name beside
    /// it, and nothing a rename writes is read again.
    #[test]
    fn moved_files_are_named_by_their_exact_paths() {
        let tmp = TempDir::new().unwrap();
        for file in [
            "content/notes/a.md",
            "content/notes/a.md2",
            "content/notes 2/a.md",
            "content/x/c.md",
            "content/b.md",
            "content/b.md2",
            "content/c.md",
        ] {
            tmp.child(file).write_str("x").unwrap();
        }
        let root = tmp.path();
        let renames = [
            (PathBuf::from("content/notes"), PathBuf::from("content/n2")),
            (PathBuf::from("content/x"), PathBuf::from("content/x b")),
            (PathBuf::from("content/b.md"), PathBuf::from("content/c.md")),
            (PathBuf::from("content/c.md"), PathBuf::from("content/d.md")),
        ];
        let moved = MovedPaths::new(root, &renames);
        let at = |p: &str| root.join(p).display().to_string();
        for (text, want) in [
            (
                format!("see {}.)", at("content/notes/a.md")),
                format!("see {}.)", at("content/n2/a.md")),
            ),
            (
                format!(
                    "`{}`, '{}': \"{}\"",
                    at("content/notes/a.md"),
                    at("content/x/c.md"),
                    at("content/b.md")
                ),
                format!(
                    "`{}`, '{}': \"{}\"",
                    at("content/n2/a.md"),
                    at("content/x b/c.md"),
                    at("content/c.md")
                ),
            ),
            (at("content/notes/a.md2"), at("content/n2/a.md2")),
            (at("content/b.md2"), at("content/b.md2")),
            (
                "item `notes/a.md` of `collections.notes`".to_string(),
                "item `n2/a.md` of `collections.notes`".to_string(),
            ),
            (
                "`x/notes/a.md`, `notes/a.md2` and `b.md`".to_string(),
                "`x/notes/a.md`, `n2/a.md2` and `c.md`".to_string(),
            ),
            ("`b.md.md`".to_string(), "`b.md.md`".to_string()),
            (at("content/notes 2/a.md"), at("content/notes 2/a.md")),
            (
                "content/b.md and content/notes 2/a.md".to_string(),
                "content/c.md and content/notes 2/a.md".to_string(),
            ),
            (
                "elsewhere/content/b.md".to_string(),
                "elsewhere/content/b.md".to_string(),
            ),
        ] {
            assert_eq!(moved.apply(&text), want, "{text:?}");
        }
    }

    /// The fix for patterns `mv` can't write reads as a list of steps, whatever their number.
    #[test]
    fn prev_patterns_fix_lists_each_step() {
        let s = |v: &[&str]| v.iter().map(|p| p.to_string()).collect::<Vec<_>>();
        let r = |v: &[(&str, &str)]| {
            v.iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect::<Vec<_>>()
        };
        for (added, replaced, want) in [
            (s(&["e"]), r(&[]), "add it to `generate.prev_address`"),
            (
                s(&["e", "f"]),
                r(&[]),
                "add them to `generate.prev_address`",
            ),
            (
                s(&[]),
                r(&[("a", "b")]),
                "in `generate.prev_address`, replace `a` with `b`",
            ),
            (
                s(&["e"]),
                r(&[("a", "b")]),
                "in `generate.prev_address`, replace `a` with `b` and add `e`",
            ),
            (
                s(&[]),
                r(&[("a", "b"), ("c", "d")]),
                "in `generate.prev_address`, replace `a` with `b` and replace `c` with `d`",
            ),
            (
                s(&["e", "f"]),
                r(&[("a", "b"), ("c", "d")]),
                "in `generate.prev_address`, replace `a` with `b`, replace `c` with `d`, and add `e` and `f`",
            ),
            (
                s(&["e", "f", "g"]),
                r(&[("a", "b")]),
                "in `generate.prev_address`, replace `a` with `b` and add `e`, `f`, and `g`",
            ),
        ] {
            assert_eq!(prev_patterns_fix(&added, &replaced), want);
        }
    }

    fn site_of(files: &[(&str, &str)]) -> TempDir {
        let tmp = TempDir::new().unwrap();
        for (path, text) in files {
            tmp.child(path).write_str(text).unwrap();
        }
        tmp
    }

    fn planned(tmp: &TempDir, from: &str, to: &str) -> MovePlan {
        let site = Site::load(tmp.path()).unwrap();
        let req = MoveRequest {
            from: from.into(),
            to: to.into(),
        };
        let plan = plan(&site, &req);
        assert!(plan.problems.is_empty(), "{:?}", plan.problems);
        plan
    }

    fn read(tmp: &TempDir, path: &str) -> Option<String> {
        fs::read_to_string(tmp.path().join(path)).ok()
    }

    const FM: &str = "---\ntitle: T\n---\n";

    fn page_with_sidecar() -> TempDir {
        site_of(&[
            ("content/index.md", &format!("{FM}[a](@/a.md)\n")),
            ("content/a.md", FM),
            ("content/a.rhai", "fn f() { 1 }\n"),
        ])
    }

    #[test]
    fn a_failed_rename_undoes_the_renames_and_folders_before_it() {
        let tmp = page_with_sidecar();
        let plan = planned(&tmp, "content/a.md", "content/blog/deep/a.md");
        assert_eq!(plan.renames.len(), 2);
        let err = with_faults(&["rename 1"], || plan.apply(tmp.path())).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("nothing was changed"), "{message}");
        assert_eq!(read(&tmp, "content/a.md").as_deref(), Some(FM));
        assert!(read(&tmp, "content/a.rhai").is_some());
        assert!(!tmp.path().join("content/blog").exists());
        assert!(!tmp.path().join(STAGE).exists());
        assert_eq!(
            read(&tmp, "content/index.md").unwrap(),
            format!("{FM}[a](@/a.md)\n")
        );
    }

    #[test]
    fn a_rename_that_cant_be_undone_names_what_is_left() {
        let tmp = page_with_sidecar();
        let plan = planned(&tmp, "content/a.md", "content/blog/a.md");
        let err = with_faults(&["rename 1", "undo 0"], || plan.apply(tmp.path())).unwrap_err();
        let message = err.to_string();
        assert!(
            message.contains("`content/a.md` is still at `content/blog/a.md`"),
            "{message}"
        );
        assert!(message.contains("`content/blog`"), "{message}");
        assert!(message.contains(STAGE), "{message}");
        assert!(tmp.path().join(STAGE).exists());
    }

    #[test]
    fn a_failed_placement_still_places_the_rest() {
        let tmp = site_of(&[
            ("content/index.md", &format!("{FM}[a](@/a.md)\n")),
            ("content/b.md", &format!("{FM}[a](@/a.md)\n")),
            ("content/a.md", FM),
        ]);
        let plan = planned(&tmp, "content/a.md", "content/c.md");
        let err = with_faults(&["place 0"], || plan.apply(tmp.path())).unwrap_err();
        let message = err.to_string();
        let ApplyError::Place { failed, .. } = &err else {
            panic!("{err:?}");
        };
        assert_eq!(failed.len(), 1, "{message}");
        let (file, staged, _) = &failed[0];
        assert!(
            message.contains(&format!("`{}` is `{}`", slashed(staged), slashed(file))),
            "{message}"
        );
        // The file that failed waits in the stage; every other one is in place.
        assert!(tmp.path().join(staged).exists());
        for linker in ["content/index.md", "content/b.md"] {
            let want = if slashed(file) == linker {
                "@/a.md"
            } else {
                "@/c.md"
            };
            assert!(read(&tmp, linker).unwrap().contains(want), "{linker}");
        }
        assert_eq!(
            slashed(file) == "content/c.md",
            !read(&tmp, "content/c.md").unwrap().contains("aliases")
        );
    }
}
