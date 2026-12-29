//! Folder defaults: `_dir.toml` files under `content/` that supply front matter for every page beneath them.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use walkdir::WalkDir;

use crate::ignore::Ignore;

use crate::error::{Error, ErrorKind};
use crate::merge::{Layered, toml_to_json};

const FILE_NAME: &str = "_dir.toml";

/// The key in a `_dir.toml` that names its folder scripts.
pub(crate) const SCRIPTS_KEY: &str = "scripts";

#[derive(Debug, Default)]
pub struct DirDefaults {
    /// Keyed by folder path relative to `content/`; the root folder is the empty path.
    folders: BTreeMap<PathBuf, FolderFile>,
    /// Folders whose `_dir.toml` failed to load, so their pages are missing defaults.
    broken: BTreeSet<PathBuf>,
    /// The values of each `_dir.toml` that failed to load but reads as TOML, as (file, values), in walk order, which
    /// no page inherits but whose own fields are still checked.
    unloaded: Vec<(PathBuf, Map<String, Value>)>,
}

#[derive(Debug)]
struct FolderFile {
    value: Map<String, Value>,
    source: PathBuf,
    drafted: bool,
}

/// Reads every `_dir.toml` under `root`'s `content/` that `ignore` passes over. A bad one is reported and its
/// folder loads without defaults.
pub fn load(root: &Path, ignore: &Ignore) -> (DirDefaults, Vec<Error>) {
    load_in(&root.join("content"), root, ignore)
}

fn load_in(content: &Path, root: &Path, ignore: &Ignore) -> (DirDefaults, Vec<Error>) {
    let mut files = Vec::new();
    let mut errors = Vec::new();
    if content.is_dir() && ignore.ignores_at(root, content).is_none() {
        #[cfg(test)]
        crate::site::WALKS
            .lock()
            .unwrap()
            .push(content.to_path_buf());
        for entry in WalkDir::new(content)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(ignore.keeps(root))
        {
            match entry {
                Ok(entry) if entry.file_type().is_file() => files.push(entry.into_path()),
                Ok(_) => {}
                Err(e) => {
                    let path = e.path().unwrap_or(content).to_path_buf();
                    errors.push(Error::new(path, std::io::Error::from(e)));
                }
            }
        }
    }
    let (dirs, mut file_errors) = from_files(content, files.iter().map(PathBuf::as_path));
    errors.append(&mut file_errors);
    (dirs, errors)
}

/// Reads the `_dir.toml` files among `files`, which a walk of `content` found. A bad one is reported and its folder
/// loads without defaults.
pub(crate) fn from_files<'a>(
    content: &Path,
    files: impl IntoIterator<Item = &'a Path>,
) -> (DirDefaults, Vec<Error>) {
    let mut folders = BTreeMap::new();
    let mut broken = BTreeSet::new();
    let mut unloaded = Vec::new();
    let mut errors = Vec::new();
    for path in files {
        if path.file_name().is_none_or(|n| n != FILE_NAME) {
            continue;
        }
        let dir = path
            .parent()
            .and_then(|p| p.strip_prefix(content).ok())
            .expect("walkdir yields paths under its root")
            .to_path_buf();
        match read_folder_file(path) {
            Ok(file) => {
                folders.insert(dir, file);
            }
            Err((mut found, value)) => {
                broken.insert(dir);
                errors.append(&mut found);
                unloaded.extend(value.map(|v| (path.to_path_buf(), v)));
            }
        }
    }
    let dirs = DirDefaults {
        folders,
        broken,
        unloaded,
    };
    (dirs, errors)
}

/// True when `rel_dir` or a folder above it is one of the `broken` folders (see [`DirDefaults::broken`]).
pub(crate) fn under_broken(broken: &BTreeSet<PathBuf>, rel_dir: &Path) -> bool {
    rel_dir.ancestors().any(|dir| broken.contains(dir))
}

/// Why a `_dir.toml` failed to load: its errors and, when it reads as TOML, its values.
type Unloaded = (Vec<Error>, Option<Map<String, Value>>);

/// The file's defaults, or why it failed to load.
fn read_folder_file(path: &Path) -> Result<FolderFile, Unloaded> {
    let text = fs::read_to_string(path).map_err(|e| (vec![Error::new(path, e)], None))?;
    let table: toml::Table = toml::from_str(&text).map_err(|e| {
        (
            vec![Error::new(path, ErrorKind::Config(e.to_string()))],
            None,
        )
    })?;
    let Value::Object(value) = toml_to_json(toml::Value::Table(table)) else {
        unreachable!("a TOML table converts to a JSON object");
    };
    // Each key is checked on its own, so every problem in the file is reported in one run.
    let mut errors = Vec::new();
    let mut fail = |kind: ErrorKind| errors.push(Error::new(path, kind));
    let drafted = match value.get("draft") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            fail(ErrorKind::Config(
                "`draft` must be true or false".to_string(),
            ));
            false
        }
    };
    if value.contains_key("slug") {
        fail(ErrorKind::Address(
            "`slug` names one page, so it can't be set in `_dir.toml`".to_string(),
        ));
    }
    if value.contains_key("aliases") {
        fail(ErrorKind::Address(
            "`aliases` redirect to one page, so they can't be set in `_dir.toml`".to_string(),
        ));
    }
    if value.contains_key("generate") {
        fail(ErrorKind::Generate(
            "`generate` makes its file a pattern for pages, so it can't be set in `_dir.toml`, where every page beneath would inherit it"
                .to_string(),
        ));
    }
    if value.contains_key("paginate") {
        fail(ErrorKind::Paginate(
            "`paginate` splits one page's list across numbered pages, so it can't be set in `_dir.toml`, where every page beneath would inherit it"
                .to_string(),
        ));
    }
    if value.contains_key("terms") {
        fail(ErrorKind::Taxonomy(
            "`terms` is each page's terms, which Reuben gives as `page.terms`, so it can't be set in `_dir.toml`; rename a field of your own that uses the name"
                .to_string(),
        ));
    }
    // Checked here so a bad pattern is one error on this file, not one on every page beneath it.
    for key in ["address", "prev_address"] {
        match value.get(key) {
            None => {}
            Some(Value::String(s)) => {
                // `address` is named by the pattern's own error; `prev_address` is named here.
                match (crate::address::Pattern::parse(s), key) {
                    (Ok(_), _) => {}
                    (Err(problem), "address") => fail(ErrorKind::Address(problem)),
                    (Err(problem), _) => fail(ErrorKind::Address(format!("`{key}`: {problem}"))),
                }
            }
            Some(_) => fail(ErrorKind::Address(format!("`{key}` must be a string"))),
        }
    }
    if let Err(problem) = check_scripts(value.get(SCRIPTS_KEY)) {
        fail(ErrorKind::Config(problem));
    }
    if !errors.is_empty() {
        return Err((errors, Some(value)));
    }
    Ok(FolderFile {
        value,
        source: path.to_path_buf(),
        drafted,
    })
}

/// The shape of a `scripts` list: strings, each a `.rhai` file. Where each one leads is checked against the walk.
fn check_scripts(value: Option<&Value>) -> Result<(), String> {
    let Some(value) = value else {
        return Ok(());
    };
    let Value::Array(items) = value else {
        return Err(
            "`scripts` must be a list of `.rhai` files, such as `scripts = [\"blog.rhai\"]`".into(),
        );
    };
    for item in items {
        let Value::String(entry) = item else {
            return Err(format!(
                "`scripts` holds {item}, which isn't a path; give each script as a string"
            ));
        };
        if entry.is_empty() {
            return Err("`scripts` holds an empty name; give each script's path".into());
        }
        let name = Path::new(entry).file_name();
        if name.is_some_and(|n| n.eq_ignore_ascii_case(".rhai")) {
            return Err(format!(
                "`scripts` names `{entry}`, which has no name before `.rhai`"
            ));
        }
        let rhai = Path::new(entry)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("rhai"));
        if !rhai {
            return Err(format!(
                "`scripts` names `{entry}`, which isn't a `.rhai` file"
            ));
        }
    }
    Ok(())
}

/// The `scripts` entries of a `_dir.toml`'s values, as written; [`read_folder_file`] has checked their shape.
pub(crate) fn scripts_in(values: &Map<String, Value>) -> Vec<&str> {
    match values.get(SCRIPTS_KEY) {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

impl DirDefaults {
    /// The defaults for pages directly in `rel_dir`: the root's `_dir.toml` first, the deepest folder's last.
    pub fn defaults_for(&self, rel_dir: &Path) -> Layered {
        let mut layered = Layered::default();
        let mut chain: Vec<&Path> = rel_dir.ancestors().collect();
        chain.reverse();
        for dir in chain {
            if let Some(file) = self.folders.get(dir) {
                let mut value = file.value.clone();
                value.remove(crate::script::bindings::KEY);
                value.remove(SCRIPTS_KEY);
                layered.merge(value, &file.source);
            }
        }
        layered
    }

    /// The `_dir.toml` files that apply to pages directly in `rel_dir`, as (values, file), outermost first.
    pub(crate) fn layers_for(&self, rel_dir: &Path) -> Vec<(&Map<String, Value>, &Path)> {
        let mut chain: Vec<&Path> = rel_dir.ancestors().collect();
        chain.reverse();
        chain
            .into_iter()
            .filter_map(|dir| self.folders.get(dir))
            .map(|file| (&file.value, file.source.as_path()))
            .collect()
    }

    /// Every `_dir.toml` that loaded, as (folder relative to `content/`, values, file), in folder order.
    pub(crate) fn files(&self) -> impl Iterator<Item = (&Path, &Map<String, Value>, &Path)> {
        self.folders
            .iter()
            .map(|(dir, file)| (dir.as_path(), &file.value, file.source.as_path()))
    }

    /// The defaults as they would be once the folder `from` (relative to `content/`) is moved to `to`: each
    /// `_dir.toml` at or under `from` is keyed under `to` instead. Each file's `source` stays the real file, which
    /// messages and front matter sources name.
    pub(crate) fn moved(&self, from: &Path, to: &Path) -> DirDefaults {
        let rekey = |dir: &Path| match dir.strip_prefix(from) {
            Ok(rest) => to.join(rest),
            Err(_) => dir.to_path_buf(),
        };
        DirDefaults {
            folders: self
                .folders
                .iter()
                .map(|(dir, file)| {
                    let file = FolderFile {
                        value: file.value.clone(),
                        source: file.source.clone(),
                        drafted: file.drafted,
                    };
                    (rekey(dir), file)
                })
                .collect(),
            broken: self.broken.iter().map(|dir| rekey(dir)).collect(),
            unloaded: self.unloaded.clone(),
        }
    }

    pub(crate) fn broken(&self) -> &BTreeSet<PathBuf> {
        &self.broken
    }

    /// Each `_dir.toml` that failed to load but reads as TOML, as (file, values), in walk order.
    pub(crate) fn unloaded(&self) -> impl Iterator<Item = (&Path, &Map<String, Value>)> {
        self.unloaded
            .iter()
            .map(|(file, value)| (file.as_path(), value))
    }

    /// True when `rel_dir` or a folder above it has a `_dir.toml` that failed to load.
    /// Pages there are reported through that file, not again for what its defaults would have supplied.
    pub fn folder_broken(&self, rel_dir: &Path) -> bool {
        under_broken(&self.broken, rel_dir)
    }

    /// True when `rel_dir` or any folder above it has a `_dir.toml` with `draft = true`.
    pub fn folder_drafted(&self, rel_dir: &Path) -> bool {
        rel_dir
            .ancestors()
            .any(|dir| self.folders.get(dir).is_some_and(|f| f.drafted))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_fs::TempDir;
    use assert_fs::prelude::*;
    use serde_json::json;

    fn site(files: &[(&str, &str)]) -> TempDir {
        let tmp = TempDir::new().unwrap();
        for (path, text) in files {
            tmp.child(path).write_str(text).unwrap();
        }
        tmp
    }

    #[test]
    fn deeper_folders_override_and_tables_merge() {
        let tmp = site(&[
            ("_dir.toml", "layout = \"a\"\n[params]\nx = 1\ny = 1\n"),
            ("g/_dir.toml", "layout = \"b\"\n[params]\ny = 2\n"),
        ]);
        let (dirs, errors) = load_in(tmp.path(), tmp.path(), &Ignore::new(&[]).unwrap());
        assert!(errors.is_empty());
        let l = dirs.defaults_for(Path::new("g/sub"));
        assert_eq!(
            Value::Object(l.value),
            json!({"layout": "b", "params": {"x": 1, "y": 2}})
        );
        assert!(l.sources["params.x"].ends_with("_dir.toml"));
        assert!(l.sources["layout"].ends_with("g/_dir.toml"));
        assert_eq!(dirs.defaults_for(Path::new("")).value["layout"], json!("a"));
    }

    #[test]
    fn scripts_list_stays_out_of_the_defaults() {
        let tmp = site(&[("_dir.toml", "layout = \"a\"\nscripts = [\"s.rhai\"]\n")]);
        let (dirs, errors) = load_in(tmp.path(), tmp.path(), &Ignore::new(&[]).unwrap());
        assert!(errors.is_empty());
        let l = dirs.defaults_for(Path::new(""));
        assert_eq!(Value::Object(l.value), json!({"layout": "a"}));
        assert_eq!(scripts_in(dirs.layers_for(Path::new(""))[0].0), ["s.rhai"]);
    }

    #[test]
    fn a_bad_scripts_list_breaks_its_folder() {
        for (text, words) in [
            ("scripts = \"x.rhai\"\n", "must be a list"),
            ("scripts = [1]\n", "holds 1"),
            (
                "scripts = [\"x.md\"]\n",
                "`x.md`, which isn't a `.rhai` file",
            ),
        ] {
            let tmp = site(&[("a/_dir.toml", text)]);
            let (dirs, errors) = load_in(tmp.path(), tmp.path(), &Ignore::new(&[]).unwrap());
            assert_eq!(errors.len(), 1, "{text}");
            assert!(
                errors[0].to_string().contains(words),
                "{text}: {}",
                errors[0]
            );
            assert!(dirs.folder_broken(Path::new("a")));
        }
        let tmp = site(&[("_dir.toml", "scripts = [\"X.RHAI\"]\n")]);
        let (_, errors) = load_in(tmp.path(), tmp.path(), &Ignore::new(&[]).unwrap());
        assert!(errors.is_empty(), "the extension is matched in any case");
    }

    #[test]
    fn modules_list_stays_out_of_the_defaults() {
        let tmp = site(&[("_dir.toml", "layout = \"a\"\nmodules = [\"price\"]\n")]);
        let (dirs, errors) = load_in(tmp.path(), tmp.path(), &Ignore::new(&[]).unwrap());
        assert!(errors.is_empty());
        let l = dirs.defaults_for(Path::new(""));
        assert_eq!(Value::Object(l.value), json!({"layout": "a"}));
        assert!(!l.sources.contains_key("modules"));
        assert_eq!(
            dirs.layers_for(Path::new(""))[0].0["modules"],
            json!(["price"])
        );
    }

    #[test]
    fn drafted_folder_covers_descendants_only() {
        let tmp = site(&[("g/old/_dir.toml", "draft = true\n"), ("h/x", "")]);
        let (dirs, errors) = load_in(tmp.path(), tmp.path(), &Ignore::new(&[]).unwrap());
        assert!(errors.is_empty());
        assert!(dirs.folder_drafted(Path::new("g/old")));
        assert!(dirs.folder_drafted(Path::new("g/old/deep")));
        assert!(!dirs.folder_drafted(Path::new("g")));
        assert!(!dirs.folder_drafted(Path::new("")));
    }

    #[test]
    fn bad_toml_and_bad_draft_name_their_files() {
        let tmp = site(&[("a/_dir.toml", "x = [\n"), ("b/_dir.toml", "draft = 1\n")]);
        let (dirs, errors) = load_in(tmp.path(), tmp.path(), &Ignore::new(&[]).unwrap());
        assert!(dirs.folder_broken(Path::new("a/x")));
        assert_eq!(errors.len(), 2);
        assert!(errors[0].path.ends_with("a/_dir.toml"));
        assert!(errors[1].path.ends_with("b/_dir.toml"));
    }

    #[test]
    fn bad_address_breaks_its_folder() {
        let tmp = site(&[
            ("a/_dir.toml", "address = \"/a/:nope/\"\n"),
            ("b/_dir.toml", "address = 3\n"),
            ("c/_dir.toml", "address = \"/c/:slug/\"\n"),
        ]);
        let (dirs, errors) = load_in(tmp.path(), tmp.path(), &Ignore::new(&[]).unwrap());
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(errors[0].to_string().contains(":nope"), "{}", errors[0]);
        assert!(dirs.folder_broken(Path::new("a")));
        assert!(dirs.folder_broken(Path::new("b")));
        assert!(!dirs.folder_broken(Path::new("c")));
    }

    #[test]
    fn redirect_keys_are_checked() {
        let tmp = site(&[
            ("a/_dir.toml", "aliases = [\"/a/\"]\n"),
            ("b/_dir.toml", "prev_address = \"/b/:nope/\"\n"),
            ("c/_dir.toml", "prev_address = 3\n"),
            ("d/_dir.toml", "prev_address = \"/d/:slug.html\"\n"),
        ]);
        let (dirs, errors) = load_in(tmp.path(), tmp.path(), &Ignore::new(&[]).unwrap());
        assert_eq!(errors.len(), 3, "{errors:?}");
        assert!(errors[0].to_string().contains("aliases"), "{}", errors[0]);
        assert!(errors[1].to_string().contains(":nope"), "{}", errors[1]);
        assert!(
            errors[2].to_string().contains("`prev_address`"),
            "{}",
            errors[2]
        );
        assert!(!dirs.folder_broken(Path::new("d")));
    }

    #[test]
    fn missing_content_dir_is_empty() {
        let tmp = TempDir::new().unwrap();
        let (dirs, errors) = load(tmp.path(), &Ignore::new(&[]).unwrap());
        assert!(errors.is_empty());
        assert!(dirs.defaults_for(Path::new("a")).value.is_empty());
    }
}
