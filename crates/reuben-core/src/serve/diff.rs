//! What a rebuild changed, as the URLs a browser would notice.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use xxhash_rust::xxh3::Xxh3;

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

/// What was last seen of a copied file's source: where it was, its length and modification time, and, once a change
/// made it worth reading, its content hash.
#[derive(Debug, Clone)]
struct Print {
    src: PathBuf,
    len: u64,
    mtime: Option<SystemTime>,
    hash: Option<u64>,
}

/// Fingerprints of the sources of an output's `Copy` entries, so an unchanged source isn't read again on every rebuild.
#[derive(Debug, Default)]
pub struct Fingerprints {
    prints: HashMap<PathBuf, Print>,
}

impl Fingerprints {
    /// Records the size and modification time of every `Copy` entry of `output`, reading no file.
    /// A source whose metadata can't be read has no fingerprint.
    pub fn new(output: &Output) -> Fingerprints {
        let mut prints = Fingerprints::default();
        for (key, file) in &output.files {
            if let OutputFile::Copy(src) = file {
                prints.record(key, src);
            }
        }
        prints
    }

    /// Stores `src`'s metadata for `key` without a hash, or forgets `key` when the metadata can't be read.
    fn record(&mut self, key: &Path, src: &Path) {
        match fs::metadata(src) {
            Ok(meta) => {
                let print = Print {
                    src: src.to_path_buf(),
                    len: meta.len(),
                    mtime: meta.modified().ok(),
                    hash: None,
                };
                self.prints.insert(key.to_path_buf(), print);
            }
            Err(_) => {
                self.prints.remove(key);
            }
        }
    }

    /// Whether the source of `key` differs from what was last seen, updating the stored print.
    /// Matching `src`, length and modification time count as unchanged without a read; otherwise the file is hashed,
    /// and counts as unchanged only when the stored print has the same hash. An unreadable source is changed and
    /// forgotten.
    fn differs(&mut self, key: &Path, src: &Path) -> bool {
        let Ok(meta) = fs::metadata(src) else {
            self.prints.remove(key);
            return true;
        };
        let len = meta.len();
        let mtime = meta.modified().ok();
        let known = self.prints.get(key);
        if let (Some(mtime), Some(p)) = (mtime, known)
            && p.src == src
            && p.len == len
            && p.mtime == Some(mtime)
        {
            return false;
        }
        let Some(hash) = hash_file(src) else {
            self.prints.remove(key);
            return true;
        };
        let same = known.is_some_and(|p| p.src == src && p.hash == Some(hash));
        let print = Print {
            src: src.to_path_buf(),
            len,
            mtime,
            hash: Some(hash),
        };
        self.prints.insert(key.to_path_buf(), print);
        !same
    }
}

/// The hash of a file's bytes, read in chunks, or `None` when it can't be read.
fn hash_file(src: &Path) -> Option<u64> {
    let mut file = fs::File::open(src).ok()?;
    let mut hasher = Xxh3::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        match file.read(&mut buf) {
            Ok(0) => return Some(hasher.digest()),
            Ok(n) => hasher.update(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

/// The URL a browser shows for an output key: a trailing `index.html`, then `.html`, then a trailing `/` are dropped
/// (the root stays `/`), so `a/index.html` and `a.html` are both `/a`; anything else is `/` and the key.
/// Not percent-encoded. The live script's `norm` applies the same rule.
pub fn url_of(key: &Path) -> String {
    let parts: Vec<String> = key
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let path = format!("/{}", parts.join("/"));
    let path = match path.strip_suffix("/index.html") {
        Some(dir) => format!("{dir}/"),
        None => path,
    };
    let path = path.strip_suffix(".html").unwrap_or(&path);
    match path.strip_suffix('/') {
        Some(rest) if !rest.is_empty() => rest.to_string(),
        _ => path.to_string(),
    }
}

fn extension_is(key: &Path, wanted: &[&str]) -> bool {
    key.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| wanted.iter().any(|w| e.eq_ignore_ascii_case(w)))
}

/// Compares two outputs and updates `prints` to describe `new`.
///
/// A `Staged` entry is always counted as changed, since its bytes can't be compared; `Site::render` never makes one.
/// Bytes shared by both outputs are the same without a look at them, as an incremental rebuild leaves a reused page's.
pub fn changes(old: &Output, new: &Output, prints: &mut Fingerprints) -> Changes {
    let mut result = Changes::default();
    let removed = |result: &mut Changes, key: &Path| {
        let url = url_of(key);
        if extension_is(key, &["html", "htm"]) {
            result.removed.push(url);
        } else {
            result.assets.push(url);
        }
    };
    // Both maps are sorted, so they're walked side by side rather than looked up key by key.
    let mut olds = old.files.iter().peekable();
    for (key, file) in &new.files {
        while let Some((gone, _)) = olds.next_if(|(k, _)| *k < key) {
            removed(&mut result, gone);
        }
        let before = olds.next_if(|(k, _)| *k == key).map(|(_, f)| f);
        let changed = match (before, file) {
            (Some(OutputFile::Bytes(a)), OutputFile::Bytes(b)) => !Arc::ptr_eq(a, b) && a != b,
            (Some(OutputFile::Copy(_)), OutputFile::Copy(src)) => prints.differs(key, src),
            (_, OutputFile::Copy(src)) => {
                prints.record(key, src);
                true
            }
            _ => true,
        };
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
    for (gone, _) in olds {
        removed(&mut result, gone);
    }
    prints
        .prints
        .retain(|key, _| matches!(new.files.get(key), Some(OutputFile::Copy(_))));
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
            let file = OutputFile::Bytes(body.as_bytes().into());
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
        assert_eq!(url_of(Path::new("a/index.html")), "/a");
        assert_eq!(url_of(Path::new("my dir/é.css")), "/my dir/é.css");
    }

    #[test]
    fn url_of_matches_both_forms() {
        assert_eq!(url_of(Path::new("blog/hello.html")), "/blog/hello");
        assert_eq!(url_of(Path::new("blog/hello/index.html")), "/blog/hello");
        assert_eq!(url_of(Path::new("index.html")), "/");
        assert_eq!(url_of(Path::new("2019/a.html")), "/2019/a");
        assert_eq!(url_of(Path::new("404.html")), "/404");
    }

    #[test]
    fn identical_outputs_have_no_changes() {
        let files = [("index.html", "x"), ("site.css", "y")];
        assert!(diff(&output(&files), &output(&files)).is_empty());
    }

    #[test]
    fn shared_or_equal_bytes_are_unchanged_and_others_changed() {
        let old = output(&[
            ("a/index.html", "a"),
            ("b/index.html", "b"),
            ("c/index.html", "c"),
        ]);
        let mut new = Output {
            files: old.files.clone(),
        };
        new.files.insert(
            "b/index.html".into(),
            OutputFile::Bytes(b"b".as_slice().into()),
        );
        new.files.insert(
            "c/index.html".into(),
            OutputFile::Bytes(b"c2".as_slice().into()),
        );
        new.files.remove(Path::new("a/index.html"));
        new.files.insert(
            "0/index.html".into(),
            OutputFile::Bytes(b"0".as_slice().into()),
        );
        let got = diff(&old, &new);
        assert_eq!(got.pages, ["/0", "/c"]);
        assert_eq!(got.removed, ["/a"]);
    }

    #[test]
    fn a_new_page_is_a_changed_page() {
        let old = output(&[("index.html", "x")]);
        let new = output(&[("index.html", "x"), ("b/index.html", "b")]);
        assert_eq!(diff(&old, &new).pages, ["/b"]);
    }

    #[test]
    fn a_removed_page_is_listed() {
        let old = output(&[("index.html", "x"), ("b/index.html", "b")]);
        let new = output(&[("index.html", "x")]);
        let got = diff(&old, &new);
        assert_eq!(got.removed, ["/b"]);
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
        src.write_str("one").unwrap();
        let (old, new) = (copied(src.path()), copied(src.path()));
        let mut prints = Fingerprints::new(&old);
        src.write_str("same!").unwrap();
        assert_eq!(changes(&old, &new, &mut prints).assets, ["/img.png"]);
        src.write_str("same!").unwrap();
        assert!(changes(&new, &new, &mut prints).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn startup_reads_no_static_file() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempDir::new().unwrap();
        let src = tmp.child("img.png");
        src.write_str("data").unwrap();
        let (old, new) = (copied(src.path()), copied(src.path()));
        fs::set_permissions(src.path(), fs::Permissions::from_mode(0o000)).unwrap();
        let mut prints = Fingerprints::new(&old);
        assert!(changes(&old, &new, &mut prints).is_empty());
        fs::set_permissions(src.path(), fs::Permissions::from_mode(0o644)).unwrap();
    }

    #[test]
    fn a_moved_copy_source_is_a_change() {
        let tmp = TempDir::new().unwrap();
        let (a, b) = (tmp.child("a.png"), tmp.child("b.png"));
        a.write_str("same").unwrap();
        b.write_str("same").unwrap();
        let (old, new) = (copied(a.path()), copied(b.path()));
        let mut prints = Fingerprints::new(&old);
        assert_eq!(changes(&old, &new, &mut prints).assets, ["/img.png"]);
    }

    #[test]
    fn a_removed_stylesheet_is_an_asset() {
        let old = output(&[("s.css", "a")]);
        let got = diff(&old, &output(&[]));
        assert_eq!(got.assets, ["/s.css"]);
        assert!(got.styles.is_empty());
    }
}
