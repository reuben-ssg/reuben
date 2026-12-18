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
    let stem = name.map(|n| n.strip_suffix(".html").unwrap_or(n));
    if let Some(stem) = stem
        && (stem.is_empty() || stem.contains(['/', '\\']) || stem.contains(".."))
    {
        return Err(Error::new(
            "",
            ErrorKind::InvalidLayoutName(stem.to_string()),
        ));
    }
    let file = format!("{}.html", stem.unwrap_or("default"));
    let found = [Some(root), theme]
        .into_iter()
        .flatten()
        .map(|dir| dir.join("layouts").join(&file))
        // An ignored layout falls through to the theme's, as a missing one does.
        .find(|p| p.is_file() && ignore.ignores_at(root, p).is_none());
    match (found, stem) {
        (Some(path), _) => Ok(Some(path)),
        (None, None) => Ok(None),
        (None, Some(stem)) => Err(Error::new("", ErrorKind::LayoutNotFound(stem.to_string()))),
    }
}

type Found = Result<Option<PathBuf>, Error>;

/// Layouts found and read during one render, so each is looked up and read once however many pages use it.
/// Errors are kept too, and each page gets its own copy.
pub struct Layouts {
    root: PathBuf,
    theme: Option<PathBuf>,
    ignore: Ignore,
    /// Keyed by the layout name without `.html`; `None` is the default layout.
    found: Mutex<HashMap<Option<String>, Found>>,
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
        // `x` and `x.html` name the same layout.
        let key = name.map(|n| n.strip_suffix(".html").unwrap_or(n).to_owned());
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

/// The ids the headings of a layout's includes and `markdown()` calls must avoid.
pub enum Taken<'a> {
    /// A Markdown page's table of contents.
    Toc(&'a [TocEntry]),
    /// Every id in the content, for an HTML page without a table of contents. It is scanned only when a heading
    /// needs it.
    ContentIds,
    /// None, for a page that isn't HTML.
    Nothing,
}

/// Renders the layout at `path` around the content of the page from `page`. The headings of includes in the layout
/// get ids unique against the ids `taken` names, but don't join the page's table of contents.
pub fn render_layout(
    path: &Path,
    page: &Path,
    layouts: &Layouts,
    engine: &ScriptEngine,
    scope: &mut rhai::Scope<'static>,
    content: Html,
    taken: Taken<'_>,
) -> Result<String, Vec<Error>> {
    let fail = |kind: ErrorKind| vec![Error::new(path, kind)];
    let text = layouts.text(path).map_err(|e| vec![e])?;
    scope.push_constant("content", content);
    let extracted = blocks::extract_all(&text, 1).map_err(|e| fail(ErrorKind::Block(e)))?;

    let mut outputs = Vec::with_capacity(extracted.blocks.len());
    let mut errors = Vec::new();
    // A block that failed only because an include did adds no error: the include is reported once for the build.
    let mut failed = false;
    for block in &extracted.blocks {
        match engine.eval_block(scope, block, path, page, Escape::Html) {
            Ok(out) => outputs.push(out),
            Err(mut e) => {
                failed = true;
                if !crate::script::failed_on_include() {
                    e.pages = vec![page.to_path_buf()];
                    errors.push(Error::new(path, ErrorKind::Script(e)));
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
        match taken {
            Taken::Toc(toc) => {
                headings::rename_include_headings(toc.iter().map(|e| e.id.as_str()), &mut outputs);
            }
            Taken::ContentIds => {
                let ids = scope
                    .get("content")
                    .and_then(|d| d.read_lock::<Html>())
                    .map(|content| crate::check::page_ids(page, &content.markup))
                    .unwrap_or_default();
                headings::rename_include_headings(ids.iter().map(String::as_str), &mut outputs);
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
}
