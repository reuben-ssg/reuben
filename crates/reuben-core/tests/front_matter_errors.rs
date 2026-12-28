//! Every error in a page's front matter, and in its `a11y` table, is reported in one run, each on the file it belongs to.

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::error::{Error, Item};
use reuben_core::site::{BuildOptions, Failure, Site};

fn site_of(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

fn build(tmp: &TempDir) -> Result<(), Failure> {
    Site::load(tmp.path())?
        .build(&BuildOptions {
            drafts: false,
            out: tmp.path().join("dist"),
            jobs: None,
        })
        .map(|_| ())
}

/// Each error as `<path under the site>[ (item "<slug>")]: <message>`, sorted, so the test doesn't depend on the order
/// files load in.
fn errors(tmp: &TempDir) -> Vec<String> {
    let failure = build(tmp).unwrap_err();
    let mut shown: Vec<String> = failure.errors.iter().map(|e| show(tmp, e)).collect();
    shown.sort();
    shown
}

fn show(tmp: &TempDir, e: &Error) -> String {
    let path = e.path.strip_prefix(tmp.path()).unwrap_or(&e.path);
    let path = path.to_string_lossy().replace('\\', "/");
    format!("{path}{}: {}", Item::from(&e.instance), e.kind)
}

const BAD_DISABLE: &str =
    "config: `a11y` front matter: invalid type: string \"image-alt\", expected a sequence";
const UNKNOWN_KEY: &str =
    "config: `a11y` front matter: unknown field `unknown`, expected `disable`";
const BAD_WEIGHT: &str =
    "front matter: invalid front matter: invalid type: string \"heavy\", expected i64";

fn on(path: &str, message: &str) -> String {
    format!("{path}: {message}")
}

#[test]
fn every_error_in_an_a11y_table_is_reported() {
    let tmp = site_of(&[
        (
            "content/a.md",
            "---\ntitle: Home\na11y:\n  disable: image-alt\n  unknown: true\n---\n# Home\n",
        ),
        (
            "content/b.md",
            "+++\ntitle = \"B\"\n[a11y]\ndisable = \"image-alt\"\nunknown = true\n+++\n# B\n",
        ),
    ]);
    assert_eq!(
        errors(&tmp),
        [
            on("content/a.md", BAD_DISABLE),
            on("content/a.md", UNKNOWN_KEY),
            on("content/b.md", BAD_DISABLE),
            on("content/b.md", UNKNOWN_KEY),
        ]
    );
}

#[test]
fn a_single_error_reads_as_before() {
    let tmp = site_of(&[
        ("content/a.md", "---\ntitle: A\nweight: heavy\n---\nA\n"),
        (
            "content/b.md",
            "---\ntitle: B\na11y:\n  unknown: true\n---\nB\n",
        ),
        ("content/c.md", "---\ntitle: C\na11y: true\n---\nC\n"),
    ]);
    assert_eq!(
        errors(&tmp),
        [
            on("content/a.md", BAD_WEIGHT),
            on("content/b.md", UNKNOWN_KEY),
            on(
                "content/c.md",
                "config: `a11y` front matter: invalid type: boolean `true`, expected struct PageA11y"
            ),
        ]
    );
}
