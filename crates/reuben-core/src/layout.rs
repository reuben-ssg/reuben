//! Layouts: HTML files whose blocks are all live, resolved site-first and then from the theme.

use crate::ignore::Ignore;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use crate::blocks;
use crate::error::{Error, ErrorKind};
use crate::headings::{self, TocEntry};
use crate::incremental::record;
use crate::script::{Html, ScriptEngine};
use crate::site::PageKeyRef;
use crate::splice::Output;
use crate::template::{Escape, substitute};

/// `name` is front matter `layout`, with or without `.html`. Only an explicit name that can't be found is an error;
/// a missing `default` means the built-in shell.
pub fn find_layout(
    name: Option<&str>,
    root: &Path,
    theme: Option<&Path>,
    ignore: &Ignore,
) -> Result<Option<PathBuf>, Error> {
    let spelling = name.map(spelling);
    if let Some((exact, stem)) = spelling
        && (stem.is_empty() || stem.contains(['/', '\\']) || stem.contains(".."))
    {
        let shown = if exact { name.unwrap_or(stem) } else { stem };
        return Err(Error::new(
            "",
            ErrorKind::InvalidLayoutName(shown.to_string()),
        ));
    }
    let exact = spelling.is_some_and(|(exact, _)| exact);
    let file = match (name, spelling) {
        (Some(n), _) if exact => n.to_string(),
        (_, stem) => format!("{}.html", stem.map_or("default", |(_, s)| s)),
    };
    // An ignored layout falls through to the theme's, as a missing one does.
    let usable = |p: &Path| p.is_file() && ignore.ignores_at(root, p).is_none();
    let found = [Some(root), theme].into_iter().flatten().find_map(|dir| {
        crate::script::lookup::pick(&dir.join("layouts").join(&file), !exact, &usable)
    });
    match (found, name, spelling) {
        (Some(path), ..) => Ok(Some(path)),
        (None, None, _) | (None, _, None) => Ok(None),
        (None, Some(name), Some((exact, stem))) => {
            let shown = if exact { name } else { stem };
            Err(Error::new("", ErrorKind::LayoutNotFound(shown.to_string())))
        }
    }
}

/// Whether `name` names one file exactly, and its stem.
/// `x` and `x.html` name the same layout, which is `x.html` or, without it, `x.HTML` or the extension in another
/// case. A name that writes the extension in another case, such as `x.HTML`, names that file.
fn spelling(name: &str) -> (bool, &str) {
    let exact = !name.ends_with(".html") && name.to_ascii_lowercase().ends_with(".html");
    if exact || name.ends_with(".html") {
        // The last five bytes are ASCII, so this cuts at a character boundary.
        (exact, &name[..name.len() - ".html".len()])
    } else {
        (false, name)
    }
}

type Found = Result<Option<PathBuf>, Error>;

/// Layouts found and read during one render, so each is looked up and read once however many pages use it.
/// Errors are kept too, and each page gets its own copy.
pub struct Layouts {
    root: PathBuf,
    theme: Option<PathBuf>,
    ignore: Ignore,
    /// Keyed by whether the name is exact and the name, without `.html` unless exact; `None` is the default layout.
    found: Mutex<HashMap<Option<(bool, String)>, Found>>,
    texts: Mutex<HashMap<PathBuf, Result<Arc<str>, Error>>>,
}

impl Layouts {
    pub fn new(root: &Path, theme: Option<&Path>, ignore: &Ignore) -> Self {
        Self {
            root: root.to_path_buf(),
            theme: theme.map(Path::to_path_buf),
            ignore: ignore.clone(),
            found: Mutex::default(),
            texts: Mutex::default(),
        }
    }

    /// [`find_layout`] in this site and theme.
    pub fn find(&self, name: Option<&str>) -> Result<Option<PathBuf>, Error> {
        // `x` and `x.html` name the same layout; `x.HTML` names one file, which may differ.
        let key = name.map(|n| match spelling(n) {
            (true, _) => (true, n.to_owned()),
            (false, stem) => (false, stem.to_owned()),
        });
        let mut found = self.found.lock().unwrap_or_else(PoisonError::into_inner);
        let found = found
            .entry(key)
            .or_insert_with(|| find_layout(name, &self.root, self.theme.as_deref(), &self.ignore))
            .clone();
        if let Ok(Some(path)) = &found {
            record::note_file(path);
        }
        found
    }

    /// The text of the layout at `path`, or the error reading it, which names `path`.
    fn text(&self, path: &Path) -> Result<Arc<str>, Error> {
        let mut texts = self.texts.lock().unwrap_or_else(PoisonError::into_inner);
        texts
            .entry(path.to_path_buf())
            .or_insert_with(|| {
                fs::read_to_string(path)
                    .map(Arc::from)
                    .map_err(|e| Error::new(path, e))
            })
            .clone()
    }
}

/// The ids the headings of a layout's includes and `markdown()` calls must avoid. On an HTML page that is every id on
/// the finished page, scanned only when such a heading is there.
pub enum Taken<'a> {
    /// A Markdown page's: every id on the page, and its table of contents.
    Toc(&'a [TocEntry]),
    /// An HTML page's without a table of contents: every id on the page.
    ContentIds,
    /// None, for a page that isn't HTML.
    Nothing,
}

/// Renders the layout at `path` around the content of the page from `page`. The headings of includes in the layout
/// get ids unique against the ids `taken` names, but don't join the page's table of contents.
pub fn render_layout(
    path: &Path,
    page: PageKeyRef<'_>,
    layouts: &Layouts,
    engine: &ScriptEngine,
    scope: &mut rhai::Scope<'static>,
    content: Html,
    taken: Taken<'_>,
) -> Result<String, Vec<Error>> {
    let fail = |kind: ErrorKind| vec![Error::new(path, kind)];
    let text = layouts.text(path).map_err(|e| vec![e])?;
    scope.push_constant(
        "content",
        crate::script::retry::constant(rhai::Dynamic::from(content)),
    );
    let extracted = blocks::extract_all(&text, 1).map_err(|e| fail(ErrorKind::Block(e)))?;

    let mut outputs = Vec::with_capacity(extracted.blocks.len());
    let mut errors = Vec::new();
    // A block that failed only because an include did adds no error: the include is reported once for the build.
    let mut failed = false;
    for block in &extracted.blocks {
        match engine.eval_block(scope, block, path, page.source, Escape::Html) {
            Ok(out) => outputs.push(out),
            Err(mut e) => {
                failed = true;
                if !crate::script::failed_on_include() {
                    e.pages = vec![page.owned()];
                    errors.push(Error::new(path, ErrorKind::Script(Box::new(e))));
                }
                outputs.push(Output::Nothing);
            }
        }
    }
    if failed {
        return Err(errors);
    }

    let headed = outputs
        .iter()
        .any(|o| matches!(o, Output::Html(m) if !m.headings.is_empty()));
    if headed {
        // The headings avoid every other id on the finished page: the layout's own markup, its other blocks' output
        // with the content among it, and other ids in their own blocks.
        match taken {
            Taken::Toc(toc) => crate::template::unique_heading_ids(
                page.source,
                &extracted.text,
                &mut outputs,
                toc.iter().map(|e| e.id.as_str()),
            ),
            Taken::ContentIds => {
                crate::template::unique_heading_ids(page.source, &extracted.text, &mut outputs, [])
            }
            Taken::Nothing => headings::rename_include_headings([], &mut outputs),
        }
    }
    Ok(substitute(&extracted.text, &outputs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_fs::TempDir;
    use assert_fs::prelude::*;

    #[test]
    fn a_layout_is_found_and_read_once_per_render() {
        let tmp = TempDir::new().unwrap();
        tmp.child("layouts/default.html").write_str("one").unwrap();
        let layouts = Layouts::new(tmp.path(), None, &Ignore::default());
        let path = layouts.find(None).unwrap().unwrap();
        assert_eq!(&*layouts.text(&path).unwrap(), "one");
        fs::write(&path, "two").unwrap();
        assert_eq!(&*layouts.text(&path).unwrap(), "one");
        fs::remove_file(&path).unwrap();
        assert_eq!(layouts.find(None).unwrap(), Some(path));
        // A fresh render sees the change.
        assert_eq!(
            Layouts::new(tmp.path(), None, &Ignore::default())
                .find(None)
                .unwrap(),
            None
        );
    }

    #[test]
    fn lookups_are_kept_per_name_with_their_errors() {
        let tmp = TempDir::new().unwrap();
        tmp.child("theme/layouts/x.html").write_str("x").unwrap();
        let theme = tmp.path().join("theme");
        let layouts = Layouts::new(tmp.path(), Some(&theme), &Ignore::default());
        assert_eq!(
            layouts.find(Some("x")).unwrap(),
            Some(theme.join("layouts/x.html"))
        );
        assert_eq!(layouts.find(None).unwrap(), None);
        for _ in 0..2 {
            let err = layouts.find(Some("nope")).unwrap_err();
            assert!(matches!(&err.kind, ErrorKind::LayoutNotFound(n) if n == "nope"));
            let err = layouts.find(Some("../x")).unwrap_err();
            assert!(matches!(&err.kind, ErrorKind::InvalidLayoutName(n) if n == "../x"));
        }
        tmp.child("layouts/x.html").write_str("site").unwrap();
        assert_eq!(
            layouts.find(Some("x.html")).unwrap(),
            Some(theme.join("layouts/x.html"))
        );
    }

    #[test]
    fn a_read_error_is_kept_and_names_the_layout() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("layouts/gone.html");
        let layouts = Layouts::new(tmp.path(), None, &Ignore::default());
        for _ in 0..2 {
            let err = layouts.text(&path).unwrap_err();
            assert_eq!(err.path, path);
            assert!(
                matches!(&err.kind, ErrorKind::Io(e) if e.kind() == std::io::ErrorKind::NotFound)
            );
        }
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "late").unwrap();
        assert!(layouts.text(&path).is_err());
    }

    /// Whether `dir`'s file system tells `x.html` and `x.HTML` apart.
    fn case_sensitive(dir: &Path) -> bool {
        fs::write(dir.join("probe.html"), "").unwrap();
        let sensitive = !dir.join("probe.HTML").exists();
        fs::remove_file(dir.join("probe.html")).unwrap();
        sensitive
    }

    #[test]
    fn a_layout_name_finds_html_in_any_case() {
        let tmp = TempDir::new().unwrap();
        tmp.child("layouts/post.HTML").write_str("post").unwrap();
        tmp.child("layouts/default.Html")
            .write_str("default")
            .unwrap();
        let layouts = Layouts::new(tmp.path(), None, &Ignore::default());
        for name in [Some("post"), Some("post.HTML"), None] {
            let found = layouts.find(name).unwrap();
            assert!(
                found.as_ref().is_some_and(|p| p.is_file()),
                "{name:?}: {found:?}"
            );
        }
        let text = |name| fs::read_to_string(layouts.find(name).unwrap().unwrap()).unwrap();
        assert_eq!(text(Some("post")), "post");
        assert_eq!(text(None), "default");
    }

    #[test]
    fn a_layout_name_without_html_prefers_the_lowercase_file() {
        let tmp = TempDir::new().unwrap();
        tmp.child("layouts/post.HTML").write_str("upper").unwrap();
        if !case_sensitive(&tmp.path().join("layouts")) {
            return;
        }
        tmp.child("layouts/post.html").write_str("lower").unwrap();
        let layouts = Layouts::new(tmp.path(), None, &Ignore::default());
        assert_eq!(
            layouts.find(Some("post")).unwrap(),
            Some(tmp.path().join("layouts/post.html"))
        );
        // A name with the extension names that file.
        assert_eq!(
            layouts.find(Some("post.HTML")).unwrap(),
            Some(tmp.path().join("layouts/post.HTML"))
        );
    }

    #[test]
    fn a_site_layout_in_any_case_comes_before_the_themes() {
        let tmp = TempDir::new().unwrap();
        tmp.child("layouts/x.HTML").write_str("site").unwrap();
        tmp.child("theme/layouts/x.html")
            .write_str("theme")
            .unwrap();
        let theme = tmp.path().join("theme");
        let layouts = Layouts::new(tmp.path(), Some(&theme), &Ignore::default());
        let found = layouts.find(Some("x")).unwrap().unwrap();
        assert!(found.starts_with(tmp.path().join("layouts")), "{found:?}");
    }

    #[test]
    fn names_that_find_different_files_are_kept_apart() {
        let tmp = TempDir::new().unwrap();
        tmp.child("layouts/post.HTML").write_str("exact").unwrap();
        tmp.child("layouts/post.HTML.html")
            .write_str("longer")
            .unwrap();
        let layouts = Layouts::new(tmp.path(), None, &Ignore::default());
        let text = |name| fs::read_to_string(layouts.find(Some(name)).unwrap().unwrap()).unwrap();
        assert_eq!(text("post.HTML"), "exact");
        assert_eq!(text("post.HTML.html"), "longer");
    }

    #[test]
    fn an_exact_name_that_misses_is_named_as_written() {
        let tmp = TempDir::new().unwrap();
        let layouts = Layouts::new(tmp.path(), None, &Ignore::default());
        let err = layouts.find(Some("post.HTML")).unwrap_err();
        assert!(
            matches!(&err.kind, ErrorKind::LayoutNotFound(n) if n == "post.HTML"),
            "{err:?}"
        );
        let err = layouts.find(Some("../x.HTML")).unwrap_err();
        assert!(
            matches!(&err.kind, ErrorKind::InvalidLayoutName(n) if n == "../x.HTML"),
            "{err:?}"
        );
        let err = layouts.find(Some("nope.html")).unwrap_err();
        assert!(
            matches!(&err.kind, ErrorKind::LayoutNotFound(n) if n == "nope"),
            "{err:?}"
        );
    }
}
