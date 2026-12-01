//! What a rebuild changed, as the URLs a browser would notice.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use xxhash_rust::xxh3::xxh3_64;

use crate::output::{Output, OutputFile};

/// The URLs a rebuild changed, each list sorted.
#[derive(Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Changes {
    /// Pages that are new or whose bytes changed.
    pub pages: Vec<String>,
    /// Pages that no longer exist.
    pub removed: Vec<String>,
    /// Stylesheets that are new or changed.
    pub styles: Vec<String>,
    /// Any other file that changed, and any removed file that isn't a page.
    pub assets: Vec<String>,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.pages.is_empty()
            && self.removed.is_empty()
            && self.styles.is_empty()
            && self.assets.is_empty()
    }
}

/// What was last seen of a copied file's source: its length, modification time and content hash.
#[derive(Debug, Clone)]
struct Print {
    len: u64,
    mtime: Option<SystemTime>,
    hash: u64,
}

/// Fingerprints of the sources of an output's `Copy` entries, so an unchanged source isn't read again on every rebuild.
#[derive(Debug, Default)]
pub struct Fingerprints {
    prints: HashMap<PathBuf, Print>,
}

impl Fingerprints {
    /// Fingerprints every `Copy` entry of `output`. A source that can't be read has no fingerprint.
    pub fn new(output: &Output) -> Fingerprints {
        let mut prints = Fingerprints::default();
        for (key, file) in &output.files {
            if let OutputFile::Copy(src) = file {
                prints.refresh(key, src);
            }
        }
        prints
    }

    /// Fingerprints `src` for `key`, reusing the stored hash when its length and modification time are unchanged.
    /// Returns the hash, or `None` (and forgets `key`) when the source can't be read.
    fn refresh(&mut self, key: &Path, src: &Path) -> Option<u64> {
        let meta = fs::metadata(src).ok();
        let len = meta.as_ref().map(fs::Metadata::len);
        let mtime = meta.as_ref().and_then(|m| m.modified().ok());
        let known = self.prints.get(key);
        if let (Some(len), Some(mtime), Some(p)) = (len, mtime, known)
            && p.len == len
            && p.mtime == Some(mtime)
        {
            return Some(p.hash);
        }
        match fs::read(src) {
            Ok(bytes) => {
                let hash = xxh3_64(&bytes);
                let print = Print {
                    len: bytes.len() as u64,
                    mtime,
                    hash,
                };
                self.prints.insert(key.to_path_buf(), print);
                Some(hash)
            }
            Err(_) => {
                self.prints.remove(key);
                None
            }
        }
    }
}

/// The URL a browser shows for an output key: `index.html` is `/`, `a/index.html` is `/a/`, anything else is `/` and
/// the key. Not percent-encoded.
pub fn url_of(key: &Path) -> String {
    let parts: Vec<String> = key
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let path = parts.join("/");
    if parts.last().is_some_and(|n| n == "index.html") {
        let dir = &path[..path.len() - "index.html".len()];
        return format!("/{dir}");
    }
    format!("/{path}")
}

fn extension_is(key: &Path, wanted: &[&str]) -> bool {
    key.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| wanted.iter().any(|w| e.eq_ignore_ascii_case(w)))
}

/// Compares two outputs and updates `prints` to describe `new`.
///
/// A `Staged` entry is always counted as changed, since its bytes can't be compared; `Site::render` never makes one.
pub fn changes(old: &Output, new: &Output, prints: &mut Fingerprints) -> Changes {
    let mut result = Changes::default();
    let mut stale: Vec<PathBuf> = Vec::new();
    for (key, file) in &new.files {
        let before = old.files.get(key);
        let changed = match (before, file) {
            (Some(OutputFile::Bytes(a)), OutputFile::Bytes(b)) => a != b,
            (Some(OutputFile::Copy(_)), OutputFile::Copy(src)) => {
                let was = prints.prints.get(key).map(|p| p.hash);
                let now = prints.refresh(key, src);
                was.is_none() || now.is_none() || was != now
            }
            (_, OutputFile::Copy(src)) => {
                prints.refresh(key, src);
                true
            }
            _ => true,
        };
        if !matches!(file, OutputFile::Copy(_)) {
            stale.push(key.clone());
        }
        if !changed {
            continue;
        }
        let url = url_of(key);
        if extension_is(key, &["html", "htm"]) {
            result.pages.push(url);
        } else if extension_is(key, &["css"]) {
            result.styles.push(url);
        } else {
            result.assets.push(url);
        }
    }
    for key in &stale {
        prints.prints.remove(key);
    }
    prints.prints.retain(|key, _| new.files.contains_key(key));
    for key in old.files.keys().filter(|k| !new.files.contains_key(*k)) {
        let url = url_of(key);
        if extension_is(key, &["html", "htm"]) {
            result.removed.push(url);
        } else {
            result.assets.push(url);
        }
    }
    result.pages.sort();
    result.removed.sort();
    result.styles.sort();
    result.assets.sort();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_fs::TempDir;
    use assert_fs::prelude::*;

    fn output(files: &[(&str, &str)]) -> Output {
        let mut output = Output::default();
        for (key, body) in files {
            let file = OutputFile::Bytes(body.as_bytes().to_vec());
            output.files.insert(PathBuf::from(key), file);
        }
        output
    }

    fn diff(old: &Output, new: &Output) -> Changes {
        changes(old, new, &mut Fingerprints::new(old))
    }

    #[test]
    fn urls_are_decoded_paths() {
        assert_eq!(url_of(Path::new("index.html")), "/");
        assert_eq!(url_of(Path::new("a/index.html")), "/a/");
        assert_eq!(url_of(Path::new("404.html")), "/404.html");
        assert_eq!(url_of(Path::new("my dir/é.css")), "/my dir/é.css");
    }

    #[test]
    fn identical_outputs_have_no_changes() {
        let files = [("index.html", "x"), ("site.css", "y")];
        assert!(diff(&output(&files), &output(&files)).is_empty());
    }

    #[test]
    fn a_new_page_is_a_changed_page() {
        let old = output(&[("index.html", "x")]);
        let new = output(&[("index.html", "x"), ("b/index.html", "b")]);
        assert_eq!(diff(&old, &new).pages, ["/b/"]);
    }

    #[test]
    fn a_removed_page_is_listed() {
        let old = output(&[("index.html", "x"), ("b/index.html", "b")]);
        let new = output(&[("index.html", "x")]);
        let got = diff(&old, &new);
        assert_eq!(got.removed, ["/b/"]);
        assert!(got.pages.is_empty());
    }

    #[test]
    fn assets_and_styles_are_listed_apart() {
        let old = output(&[("site.css", "a"), ("logo.png", "a"), ("x.js", "a")]);
        let new = output(&[("site.css", "b"), ("logo.png", "b")]);
        let got = diff(&old, &new);
        assert_eq!(got.styles, ["/site.css"]);
        assert_eq!(got.assets, ["/logo.png", "/x.js"]);
        assert!(got.pages.is_empty());
    }

    fn copied(src: &Path) -> Output {
        let mut output = Output::default();
        output
            .files
            .insert("img.png".into(), OutputFile::Copy(src.to_path_buf()));
        output
    }

    #[test]
    fn an_edited_copy_is_a_change() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.child("img.png");
        src.write_str("one").unwrap();
        let (old, new) = (copied(src.path()), copied(src.path()));
        let mut prints = Fingerprints::new(&old);
        src.write_str("three!").unwrap();
        assert_eq!(changes(&old, &new, &mut prints).assets, ["/img.png"]);
        assert!(changes(&new, &new, &mut prints).is_empty());
    }

    #[test]
    fn a_touched_copy_with_the_same_bytes_is_no_change() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.child("img.png");
        src.write_str("same").unwrap();
        let (old, new) = (copied(src.path()), copied(src.path()));
        let mut prints = Fingerprints::new(&old);
        src.write_str("same").unwrap();
        assert!(changes(&old, &new, &mut prints).is_empty());
    }
}
