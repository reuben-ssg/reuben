//! `reuben mv`: works out a move of a page, a folder or a static file in full before anything on disk changes.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

use crate::assets::percent_encode;
use crate::css::is_partial_css;
use crate::dirs::{self, DirDefaults};
use crate::error::Error;
use crate::frontmatter;
use crate::linkspan::{self, DestKind, Shape};
use crate::script::bindings;
use crate::site::{
    Page, PageKind, RouteFailure, Site, content_walk_loads, is_junk, is_static_sidecar, output_key,
    route_page,
};
use crate::{check, config, links, splice};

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
    #[error(
        "`{}` would replace `{}`, which exists",
        slashed(path),
        slashed(existing)
    )]
    DestinationExists { path: PathBuf, existing: PathBuf },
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
    let out = plan(site, req, &mut problems);
    problems.extend(site.load_errors.iter().cloned().map(MoveProblem::LoadError));
    (out, problems)
}

fn plan(site: &Site, req: &MoveRequest, problems: &mut Vec<MoveProblem>) -> Vec<Moved> {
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
    // A folder moved under a `.` name is skipped by the content walk, and all it holds with it.
    if is_dir
        && from_side == Top::Content
        && dest
            .components()
            .any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
    {
        problems.push(MoveProblem::ChangesKind {
            path: from.clone(),
            dest: dest.clone(),
        });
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
    let dirs = match from_side {
        Top::Content if is_dir => {
            let content = |p: &Path| p.strip_prefix("content").unwrap_or(p).to_path_buf();
            Some(load_dirs(root).moved(&content(&from), &content(&dest)))
        }
        Top::Content => Some(load_dirs(root)),
        Top::Static => None,
    };
    let by_source: HashMap<&Path, &Page> =
        site.pages.iter().map(|p| (p.source.as_path(), p)).collect();
    let mut out = Vec::new();
    // The destination, and each moving or would-be sidecar's, mustn't exist.
    let mut targets: Vec<(PathBuf, PathBuf)> = vec![(from.clone(), dest.clone())];
    for file in &files {
        let rel_root = file.strip_prefix(root).unwrap_or(file).to_path_buf();
        let rest = rel_root.strip_prefix(&from).unwrap_or(Path::new(""));
        let dest_file = match rest.as_os_str().is_empty() {
            true => dest.clone(),
            false => dest.join(rest),
        };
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
                            targets.push((src, sidecar_dest));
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
    for (source, target) in targets {
        if let Some(existing) = existing_like(root, &target, &source) {
            problems.push(MoveProblem::DestinationExists {
                path: target,
                existing,
            });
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

fn load_dirs(root: &Path) -> DirDefaults {
    dirs::load(&root.join("content")).0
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
    let text = fs::read_to_string(&page.source).map_err(|e| vec![Error::new(&page.source, e)])?;
    let mut raw = frontmatter::parse_raw(&text).map_err(|e| vec![Error::new(&page.source, e)])?;
    raw.value.remove(bindings::KEY);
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
        site.config.trailing_slash,
    ) {
        Ok(routed) => Ok(routed.placed.route.url),
        Err(RouteFailure::FrontMatter(e)) => Err(vec![e]),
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
    if let Ok(entries) = fs::read_dir(&site.root) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(env) = name
                .strip_prefix("reuben.")
                .and_then(|n| n.strip_suffix(".toml"))
            else {
                continue;
            };
            if let Ok(config) = config::load(&site.root, Some(env)) {
                bases.push(check::base_path(&config.base_url));
            }
        }
    }
    bases.push("/".into());
    bases.sort_by_key(|b| std::cmp::Reverse(b.len()));
    bases.dedup();
    bases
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
            .filter_entry(|e| !e.file_name().to_string_lossy().starts_with('.'))
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_file())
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
