//! Turns a module or include name, plus the file that wrote it, into a file path.

use std::io;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Module,
    Include,
}

impl Kind {
    fn folder(self) -> &'static str {
        match self {
            Kind::Module => "modules",
            Kind::Include => "includes",
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Kind::Module => "module",
            Kind::Include => "include",
        }
    }

    /// The noun with its article.
    fn a_noun(self) -> &'static str {
        match self {
            Kind::Module => "a module",
            Kind::Include => "an include",
        }
    }

    /// A nested name of this kind, for messages.
    fn example(self) -> &'static str {
        match self {
            Kind::Module => "shop/price",
            Kind::Include => "shop/card.md",
        }
    }

    /// A module name may leave off `.rhai`; an include name is always the whole file name.
    fn file_name(self, name: &str) -> String {
        match self {
            Kind::Module if !name.to_ascii_lowercase().ends_with(".rhai") => {
                format!("{name}.rhai")
            }
            _ => name.to_string(),
        }
    }
}

/// Where bare names are looked up: the site's folder, then the theme's.
#[derive(Debug, Clone)]
pub(crate) struct Roots {
    pub site: PathBuf,
    pub theme: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LookupError(pub String);

impl std::fmt::Display for LookupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The canonical path of the file `name` refers to.
/// A name starting with `./` or `../` is relative to `from`, the file that wrote it; any other name is looked up in
/// the site's `modules/` or `includes/`, then the theme's.
pub(crate) fn find(
    roots: &Roots,
    kind: Kind,
    name: &str,
    from: Option<&Path>,
) -> Result<PathBuf, LookupError> {
    if name.starts_with("./") || name.starts_with("../") {
        find_relative(roots, kind, name, from)
    } else {
        find_bare(roots, kind, name)
    }
}

fn find_bare(roots: &Roots, kind: Kind, name: &str) -> Result<PathBuf, LookupError> {
    let (noun, a_noun, folder) = (kind.noun(), kind.a_noun(), kind.folder());
    // Only plain components, so joining can't replace the folder (an absolute name) or climb out of it.
    if name.is_empty()
        || !Path::new(name)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(LookupError(format!(
            "`{name}` isn't {a_noun} name: name a file in `{folder}/` (like `{}`), or start with `./` or `../` for a file beside this one",
            kind.example()
        )));
    }
    let file = kind.file_name(name);
    let dirs: Vec<PathBuf> = std::iter::once(&roots.site)
        .chain(roots.theme.as_ref())
        .map(|root| root.join(folder))
        .collect();
    if let Some(dir) = dirs.iter().find(|d| d.join(&file).is_file()) {
        // A symlink in the folder may point outside it.
        let real = canonical(&dir.join(&file))?;
        if !real.starts_with(canonical(dir)?) {
            return Err(LookupError(format!(
                "`{name}` leaves the site: {a_noun} found in `{}/` must be inside it",
                dir.display()
            )));
        }
        return Ok(real);
    }
    if dirs.iter().any(|d| d.join(name).is_dir()) {
        return Err(is_a_folder(kind, name));
    }
    let looked = dirs
        .iter()
        .map(|d| format!("`{}/`", d.display()))
        .collect::<Vec<_>>()
        .join(" and ");
    Err(LookupError(format!(
        "no {noun} `{name}`: looked for `{file}` in {looked}"
    )))
}

fn find_relative(
    roots: &Roots,
    kind: Kind,
    name: &str,
    from: Option<&Path>,
) -> Result<PathBuf, LookupError> {
    let noun = kind.noun();
    let Some(from) = from else {
        return Err(LookupError(format!(
            "`{name}` is relative, but nothing names a file it's relative to here; name a file in `{}/` instead",
            kind.folder()
        )));
    };
    let root = canonical(&roots.site)?;
    // A page or module under a relative site root names itself with that root in front already.
    let from = if from.starts_with(&roots.site) {
        from.to_path_buf()
    } else {
        roots.site.join(from)
    };
    let base = from.parent().unwrap_or(&from);
    let base = base.canonicalize().unwrap_or_else(|_| {
        let base = normalize(base);
        match base.strip_prefix(normalize(&roots.site)) {
            Ok(rest) => root.join(rest),
            Err(_) => base,
        }
    });
    let leaves = || {
        let site = if normalize(&roots.site).as_os_str().is_empty() {
            "the site folder".to_string()
        } else {
            format!("`{}`", roots.site.display())
        };
        LookupError(format!(
            "`{name}` leaves the site: {} named with `./` or `../` must be inside {site}",
            kind.a_noun()
        ))
    };
    let mut path = normalize(&base.join(kind.file_name(name)));
    let in_root = path.starts_with(&root);
    if !in_root {
        // A folder inside the site may be a symlink to somewhere else (`content/`, say), which puts the canonical
        // path outside the root. The name then means what it says on the page's path as written, under the site folder.
        let written = from.parent().and_then(|dir| {
            let rest = dir
                .join(kind.file_name(name))
                .strip_prefix(&roots.site)
                .ok()?
                .to_path_buf();
            let mut depth = 0i32;
            for component in rest.components() {
                match component {
                    Component::Normal(_) => depth += 1,
                    Component::ParentDir => depth -= 1,
                    _ => {}
                }
                if depth < 0 {
                    return None;
                }
            }
            Some(root.join(normalize(&rest)))
        });
        let Some(written) = written else {
            return Err(leaves());
        };
        path = written;
    }
    // Noted whether or not it exists: a script that caught the miss renders differently once the file appears.
    crate::incremental::record::note_file(&path);
    if !path.is_file() {
        if normalize(&base.join(name)).is_dir() {
            return Err(is_a_folder(kind, name));
        }
        return Err(LookupError(format!(
            "no {noun} `{name}`: looked for `{}`",
            path.display()
        )));
    }
    // A symlink inside the site may still point outside it.
    // Outside the root only through a linked folder, so the file itself must not be redirected anywhere else.
    let real = canonical(&path)?;
    if !real.starts_with(&root) {
        let in_linked_folder = path
            .parent()
            .zip(path.file_name())
            .and_then(|(dir, file)| Some(dir.canonicalize().ok()?.join(file)))
            .is_some_and(|expected| expected == real);
        if in_root || !in_linked_folder {
            return Err(leaves());
        }
    }
    Ok(real)
}

fn is_a_folder(kind: Kind, name: &str) -> LookupError {
    LookupError(format!(
        "`{name}` is a folder, not {}; name a file inside it, like `{name}/<name>`",
        kind.a_noun()
    ))
}

fn canonical(path: &Path) -> Result<PathBuf, LookupError> {
    path.canonicalize()
        .map_err(|e| LookupError(format!("{}: {e}", path.display())))
}

/// Resolves `.` and `..` without touching the file system, so a path that doesn't exist can still be checked.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// The `.rhai` files directly in `dir`, in no particular order.
pub(crate) fn list_rhai(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_file()
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("rhai"))
        {
            files.push(path);
        }
    }
    Ok(files)
}

/// The `.rhai` files anywhere under `dir`, relative to it, in sorted order.
/// Symlinked folders aren't followed, so a link back up the tree can't loop.
/// An unreadable folder or entry is reported and the rest is still listed.
/// A `dir` that doesn't exist gives one `NotFound` error.
pub(crate) fn list_rhai_tree(dir: &Path) -> (Vec<PathBuf>, Vec<io::Error>) {
    fn walk(dir: &Path, rel: &Path, out: &mut Vec<PathBuf>, errors: &mut Vec<io::Error>) {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) => {
                // The top folder is named by the caller; a folder inside it has to name itself.
                errors.push(if rel.as_os_str().is_empty() {
                    e
                } else {
                    io::Error::new(e.kind(), format!("{}: {e}", dir.display()))
                });
                return;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    errors.push(e);
                    continue;
                }
            };
            let path = entry.path();
            let rel = rel.join(entry.file_name());
            match entry.file_type() {
                Ok(t) if t.is_dir() => walk(&path, &rel, out, errors),
                Ok(_) => {
                    if path.is_file()
                        && path
                            .extension()
                            .is_some_and(|e| e.eq_ignore_ascii_case("rhai"))
                    {
                        out.push(rel);
                    }
                }
                Err(e) => errors.push(e),
            }
        }
    }
    let mut files = Vec::new();
    let mut errors = Vec::new();
    walk(dir, Path::new(""), &mut files, &mut errors);
    files.sort();
    (files, errors)
}

#[cfg(test)]
mod tests {
    use assert_fs::TempDir;
    use assert_fs::prelude::*;

    use super::*;

    fn site() -> (TempDir, Roots) {
        let dir = TempDir::new().unwrap();
        let roots = Roots {
            site: dir.path().join("site"),
            theme: Some(dir.path().join("theme")),
        };
        std::fs::create_dir_all(&roots.site).unwrap();
        (dir, roots)
    }

    fn canonical(path: PathBuf) -> PathBuf {
        path.canonicalize().unwrap()
    }

    #[test]
    fn bare_name_prefers_site_over_theme() {
        let (dir, roots) = site();
        dir.child("site/modules/price.rhai").touch().unwrap();
        dir.child("theme/modules/price.rhai").touch().unwrap();
        let found = find(&roots, Kind::Module, "price", None).unwrap();
        assert_eq!(found, canonical(roots.site.join("modules/price.rhai")));
    }

    #[test]
    fn bare_name_falls_back_to_the_theme() {
        let (dir, roots) = site();
        dir.child("theme/modules/price.rhai").touch().unwrap();
        let found = find(&roots, Kind::Module, "price", None).unwrap();
        assert_eq!(
            found,
            canonical(dir.path().join("theme/modules/price.rhai"))
        );
    }

    #[test]
    fn module_name_may_omit_rhai_and_nest() {
        let (dir, roots) = site();
        dir.child("site/modules/shop/price.rhai").touch().unwrap();
        dir.child("site/includes/warning.md").touch().unwrap();
        assert_eq!(
            find(&roots, Kind::Module, "shop/price", None).unwrap(),
            canonical(roots.site.join("modules/shop/price.rhai"))
        );
        assert_eq!(
            find(&roots, Kind::Module, "shop/price.rhai", None).unwrap(),
            canonical(roots.site.join("modules/shop/price.rhai"))
        );
        assert_eq!(
            find(&roots, Kind::Include, "warning.md", None).unwrap(),
            canonical(roots.site.join("includes/warning.md"))
        );
        assert!(find(&roots, Kind::Include, "warning", None).is_err());
    }

    #[test]
    fn relative_name_resolves_against_the_naming_file() {
        let (dir, roots) = site();
        dir.child("site/content/shop/_dir.toml").touch().unwrap();
        dir.child("site/content/shop/discounts.rhai")
            .touch()
            .unwrap();
        let from = roots.site.join("content/shop/_dir.toml");
        assert_eq!(
            find(&roots, Kind::Module, "./discounts.rhai", Some(&from)).unwrap(),
            canonical(roots.site.join("content/shop/discounts.rhai"))
        );
        let deeper = roots.site.join("content/shop/deep/page.md");
        dir.child("site/content/shop/deep/page.md").touch().unwrap();
        assert_eq!(
            find(&roots, Kind::Module, "../discounts", Some(&deeper)).unwrap(),
            canonical(roots.site.join("content/shop/discounts.rhai"))
        );
    }

    #[test]
    fn relative_from_is_taken_from_the_site_root() {
        let (dir, roots) = site();
        dir.child("site/content/discounts.rhai").touch().unwrap();
        assert_eq!(
            find(
                &roots,
                Kind::Module,
                "./discounts",
                Some(Path::new("content/page.md"))
            )
            .unwrap(),
            canonical(roots.site.join("content/discounts.rhai"))
        );
    }

    #[test]
    fn relative_name_may_not_leave_the_site_root() {
        let (dir, roots) = site();
        dir.child("site/content/page.md").touch().unwrap();
        dir.child("outside/x.rhai").touch().unwrap();
        let from = roots.site.join("content/page.md");
        let err = find(&roots, Kind::Module, "../../../etc/x.rhai", Some(&from)).unwrap_err();
        assert!(err.0.contains("leaves the site"), "{}", err.0);
        let err = find(&roots, Kind::Module, "../../outside/x", Some(&from)).unwrap_err();
        assert!(err.0.contains("leaves the site"), "{}", err.0);

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                dir.path().join("outside/x.rhai"),
                roots.site.join("content/link.rhai"),
            )
            .unwrap();
            let err = find(&roots, Kind::Module, "./link", Some(&from)).unwrap_err();
            assert!(err.0.contains("leaves the site"), "{}", err.0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn bare_name_symlink_may_not_leave_its_folder() {
        let (dir, roots) = site();
        dir.child("outside/x.rhai").touch().unwrap();
        dir.child("outside/x.md").touch().unwrap();
        dir.child("site/content/y.rhai").touch().unwrap();
        std::fs::create_dir_all(roots.site.join("modules")).unwrap();
        std::fs::create_dir_all(roots.site.join("includes")).unwrap();
        std::fs::create_dir_all(dir.path().join("theme/modules")).unwrap();
        let link = std::os::unix::fs::symlink;
        link(
            dir.path().join("outside/x.rhai"),
            roots.site.join("modules/x.rhai"),
        )
        .unwrap();
        link(
            dir.path().join("outside/x.md"),
            roots.site.join("includes/x.md"),
        )
        .unwrap();
        link(
            roots.site.join("content/y.rhai"),
            dir.path().join("theme/modules/y.rhai"),
        )
        .unwrap();
        for (kind, name) in [
            (Kind::Module, "x"),
            (Kind::Include, "x.md"),
            (Kind::Module, "y"),
        ] {
            let err = find(&roots, kind, name, None).unwrap_err();
            assert!(err.0.contains("leaves the site"), "{}", err.0);
        }
    }

    #[test]
    fn bare_name_may_not_climb_or_be_absolute() {
        let (dir, roots) = site();
        dir.child("site/x.rhai").touch().unwrap();
        assert!(find(&roots, Kind::Module, "shop/../../x", None).is_err());
        let absolute = roots.site.join("x");
        assert!(find(&roots, Kind::Module, absolute.to_str().unwrap(), None).is_err());
    }

    #[test]
    fn relative_name_without_a_naming_file_is_an_error() {
        let (dir, roots) = site();
        dir.child("site/x.rhai").touch().unwrap();
        let err = find(&roots, Kind::Module, "./x", None).unwrap_err();
        assert!(err.0.contains("relative"), "{}", err.0);
    }

    #[test]
    fn a_directory_is_not_a_module() {
        let (dir, roots) = site();
        dir.child("site/modules/shop/price.rhai").touch().unwrap();
        let err = find(&roots, Kind::Module, "shop", None).unwrap_err();
        assert!(err.0.contains("folder"), "{}", err.0);
        dir.child("site/includes/notes.md/x.md").touch().unwrap();
        assert!(find(&roots, Kind::Include, "notes.md", None).is_err());
    }

    #[test]
    fn missing_name_lists_where_it_looked() {
        let (_dir, roots) = site();
        let err = find(&roots, Kind::Module, "price", None).unwrap_err();
        let site_modules = roots.site.join("modules").display().to_string();
        let theme_modules = roots
            .theme
            .as_ref()
            .unwrap()
            .join("modules")
            .display()
            .to_string();
        assert!(err.0.contains(&site_modules), "{}", err.0);
        assert!(err.0.contains(&theme_modules), "{}", err.0);
        assert!(err.0.contains("`price`"), "{}", err.0);
    }

    #[test]
    fn messages_use_the_article_and_example_of_their_kind() {
        let (dir, roots) = site();
        dir.child("site/includes/shop/card.md").touch().unwrap();
        dir.child("site/content/page.md").touch().unwrap();
        let err = find(&roots, Kind::Include, "shop/../x.md", None).unwrap_err();
        assert!(
            err.0.contains("isn't an include name") && err.0.contains("`shop/card.md`"),
            "{}",
            err.0
        );
        let err = find(&roots, Kind::Module, "shop/../x", None).unwrap_err();
        assert!(
            err.0.contains("isn't a module name") && err.0.contains("`shop/price`"),
            "{}",
            err.0
        );
        let from = roots.site.join("content/page.md");
        let err = find(&roots, Kind::Include, "../../x.md", Some(&from)).unwrap_err();
        assert!(err.0.contains("an include named with"), "{}", err.0);
        let err = find(&roots, Kind::Include, "shop", None).unwrap_err();
        assert!(err.0.contains("not an include"), "{}", err.0);
    }

    #[test]
    fn a_site_root_of_dot_is_called_the_site_folder() {
        let roots = Roots {
            site: PathBuf::from("."),
            theme: None,
        };
        let err = find(
            &roots,
            Kind::Module,
            "../../x",
            Some(Path::new("content/page.md")),
        )
        .unwrap_err();
        assert!(err.0.contains("inside the site folder"), "{}", err.0);
    }

    #[test]
    fn list_rhai_lists_only_rhai_files() {
        let (dir, roots) = site();
        dir.child("site/modules/a.rhai").touch().unwrap();
        dir.child("site/modules/b.md").touch().unwrap();
        dir.child("site/modules/sub/c.rhai").touch().unwrap();
        let files = list_rhai(&roots.site.join("modules")).unwrap();
        assert_eq!(files, [roots.site.join("modules/a.rhai")]);
    }

    #[test]
    fn list_rhai_tree_lists_nested_rhai_files_sorted() {
        let (dir, roots) = site();
        dir.child("site/modules/b.rhai").touch().unwrap();
        dir.child("site/modules/a.md").touch().unwrap();
        dir.child("site/modules/sub/c.rhai").touch().unwrap();
        dir.child("site/modules/a.rhai").touch().unwrap();
        let (files, errors) = list_rhai_tree(&roots.site.join("modules"));
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            files,
            [
                PathBuf::from("a.rhai"),
                PathBuf::from("b.rhai"),
                Path::new("sub").join("c.rhai")
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn list_rhai_tree_reports_an_unreadable_folder_and_lists_the_rest() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, roots) = site();
        dir.child("site/modules/a.rhai").touch().unwrap();
        dir.child("site/modules/locked/x.rhai").touch().unwrap();
        dir.child("site/modules/open/b.rhai").touch().unwrap();
        let locked = roots.site.join("modules/locked");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let readable = std::fs::read_dir(&locked).is_ok();
        let (files, errors) = list_rhai_tree(&roots.site.join("modules"));
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        if readable {
            return; // running as root: chmod 000 doesn't block it
        }
        assert_eq!(
            files,
            [PathBuf::from("a.rhai"), Path::new("open").join("b.rhai")]
        );
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].to_string().contains("locked"), "{errors:?}");
    }

    #[test]
    fn list_rhai_tree_of_a_missing_folder_is_one_not_found() {
        let (_dir, roots) = site();
        let (files, errors) = list_rhai_tree(&roots.site.join("nope"));
        assert!(files.is_empty());
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].kind(), io::ErrorKind::NotFound);
    }
}
