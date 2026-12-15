//! The `ignore` setting: globs of site paths that no build, check or `serve` reads.

use std::path::{Component, Path};

/// The globs `ignore` holds when no config file sets it: dot files and folders under `content/`.
pub const DEFAULT: [&str; 1] = ["content/**/.*"];

const OPTIONS: glob::MatchOptions = glob::MatchOptions {
    case_sensitive: true,
    require_literal_separator: true,
    require_literal_leading_dot: false,
};

/// The compiled `ignore` globs, matched against `/`-separated paths relative to the site root.
#[derive(Debug, Clone)]
pub struct Ignore {
    globs: Vec<(String, glob::Pattern)>,
}

impl PartialEq for Ignore {
    fn eq(&self, other: &Self) -> bool {
        self.globs().eq(other.globs())
    }
}

impl Default for Ignore {
    fn default() -> Self {
        let globs: Vec<String> = DEFAULT.iter().map(|g| g.to_string()).collect();
        Ignore::new(&globs).expect("the default globs parse")
    }
}

impl Ignore {
    /// Compiles `globs`; each one that doesn't parse, starts with `/` or has a `..` part is a message.
    pub fn new(globs: &[String]) -> Result<Ignore, Vec<String>> {
        let mut compiled = Vec::new();
        let mut problems = Vec::new();
        for written in globs {
            // `content/wip/` and `./content/wip` name the folder `content/wip`.
            let g = written
                .trim_start_matches("./")
                .trim_end_matches('/')
                .to_string();
            if g.is_empty() {
                problems.push(format!(
                    "ignore: `{written}` names no path; write a glob relative to the site root"
                ));
            } else if g.starts_with('/') || g.starts_with('\\') {
                problems.push(format!(
                    "ignore: `{written}` starts with `/`; globs are relative to the site root"
                ));
            } else if g.split(['/', '\\']).any(|part| part == "..") {
                problems.push(format!(
                    "ignore: `{written}` has a `..`; globs stay inside the site"
                ));
            } else {
                match glob::Pattern::new(&g) {
                    Ok(p) => compiled.push((g, p)),
                    Err(e) => problems.push(format!("ignore: invalid glob `{written}`: {e}")),
                }
            }
        }
        if problems.is_empty() {
            Ok(Ignore { globs: compiled })
        } else {
            Err(problems)
        }
    }

    /// The glob strings, in order.
    pub fn globs(&self) -> impl Iterator<Item = &str> {
        self.globs.iter().map(|(g, _)| g.as_str())
    }

    /// The glob that matches `rel` itself, not counting its folders; for a walk that prunes a matched folder.
    pub fn matches(&self, rel: &Path) -> Option<&str> {
        if self.globs.is_empty() {
            return None;
        }
        let shown = slashed(rel)?;
        self.globs
            .iter()
            .find(|(_, p)| p.matches_with(&shown, OPTIONS))
            .map(|(g, _)| g.as_str())
    }

    /// The glob that ignores `rel`, by matching it or any folder above it.
    pub fn ignores(&self, rel: &Path) -> Option<&str> {
        if self.globs.is_empty() {
            return None;
        }
        let mut at = rel;
        loop {
            if let Some(g) = self.matches(at) {
                return Some(g);
            }
            match at.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => at = parent,
                _ => return None,
            }
        }
    }

    /// A `filter_entry` test for a walk under `root`: it passes over each entry `ignore` matches, and so prunes a
    /// matched folder whole. The walk's own top is tested with the folders above it, so an ignored top yields nothing.
    pub fn keeps<'a>(&'a self, root: &'a Path) -> impl Fn(&walkdir::DirEntry) -> bool + 'a {
        move |e| {
            e.path()
                .strip_prefix(root)
                .map_or(true, |rel| match e.depth() {
                    0 => self.ignores(rel).is_none(),
                    _ => self.matches(rel).is_none(),
                })
        }
    }

    /// [`Ignore::ignores`] for `path` under `root`; a path outside the root is never ignored.
    pub fn ignores_at(&self, root: &Path, path: &Path) -> Option<&str> {
        self.ignores(path.strip_prefix(root).ok()?)
    }
}

/// `rel` with `/` between its names, or `None` when it isn't a plain relative path.
fn slashed(rel: &Path) -> Option<String> {
    let mut out = String::new();
    for part in rel.components() {
        match part {
            Component::Normal(name) => {
                if !out.is_empty() {
                    out.push('/');
                }
                out.push_str(&name.to_string_lossy());
            }
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ignore(globs: &[&str]) -> Ignore {
        Ignore::new(&globs.iter().map(|g| g.to_string()).collect::<Vec<_>>()).unwrap()
    }

    #[test]
    fn a_star_stays_inside_one_name_and_two_cross_folders() {
        let i = ignore(&["content/*.md", "static/**/x.txt"]);
        assert_eq!(i.ignores(Path::new("content/a.md")), Some("content/*.md"));
        assert_eq!(i.ignores(Path::new("content/a/b.md")), None);
        assert!(i.ignores(Path::new("static/x.txt")).is_some());
        assert!(i.ignores(Path::new("static/a/b/x.txt")).is_some());
    }

    #[test]
    fn a_matched_folder_covers_what_is_inside() {
        let i = ignore(&["content/drafts"]);
        assert!(i.ignores(Path::new("content/drafts/a/b.md")).is_some());
        assert_eq!(i.matches(Path::new("content/drafts/a/b.md")), None);
        assert!(i.matches(Path::new("content/drafts")).is_some());
        assert_eq!(i.ignores(Path::new("content/drafts2/a.md")), None);
    }

    #[test]
    fn matching_is_case_sensitive() {
        let i = ignore(&["content/Notes"]);
        assert!(i.ignores(Path::new("content/notes/a.md")).is_none());
        assert!(i.ignores(Path::new("content/Notes/a.md")).is_some());
    }

    #[test]
    fn the_default_ignores_dot_paths_under_content_only() {
        let i = Ignore::default();
        assert!(i.ignores(Path::new("content/.x")).is_some());
        assert!(i.ignores(Path::new("content/a/.b/c.md")).is_some());
        assert!(i.ignores(Path::new("content/a/b.md")).is_none());
        assert!(i.ignores(Path::new("static/.well-known/x")).is_none());
        assert!(i.ignores(Path::new("data/.x.toml")).is_none());
    }

    #[test]
    fn a_trailing_slash_or_leading_dot_slash_names_the_folder() {
        let i = ignore(&["content/wip/", "./static/x"]);
        assert!(i.ignores(Path::new("content/wip/a.md")).is_some());
        assert!(i.ignores(Path::new("static/x/y")).is_some());
        assert_eq!(i.globs().collect::<Vec<_>>(), ["content/wip", "static/x"]);
        assert!(Ignore::new(&["".to_string()]).is_err());
        assert!(Ignore::new(&["./".to_string()]).is_err());
    }

    #[test]
    fn bad_globs_are_all_reported() {
        let globs = ["[", "/x", "../x", "a/../b", "ok/*"].map(String::from);
        let problems = Ignore::new(&globs).unwrap_err();
        assert_eq!(problems.len(), 4, "{problems:?}");
    }

    #[test]
    fn a_path_outside_the_root_is_never_ignored() {
        let i = ignore(&["**"]);
        assert!(
            i.ignores_at(Path::new("/site"), Path::new("/theme/x"))
                .is_none()
        );
        assert!(
            i.ignores_at(Path::new("/site"), Path::new("/site/x"))
                .is_some()
        );
        assert!(ignore(&[]).ignores(Path::new("content/.x")).is_none());
    }
}
