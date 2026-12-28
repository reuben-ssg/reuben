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

/// Each error as `<path under the site>[ (item "<slug>")]: <message>`, sorted, so the test depends neither on the order
/// files load in nor on the order a file's errors come in.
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
const BAD_DRAFT: &str =
    "front matter: invalid front matter: invalid type: string \"maybe\", expected a boolean";
const BAD_WEIGHT: &str =
    "front matter: invalid front matter: invalid type: string \"heavy\", expected i64";
const NO_TITLE: &str = "front matter: `title` is required";

fn sorted<const N: usize>(mut errors: [String; N]) -> [String; N] {
    errors.sort();
    errors
}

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
        sorted([
            on("content/a.md", BAD_DISABLE),
            on("content/a.md", UNKNOWN_KEY),
            on("content/b.md", BAD_DISABLE),
            on("content/b.md", UNKNOWN_KEY),
        ])
    );
}

#[test]
fn every_bad_field_of_a_page_is_reported() {
    let tmp = site_of(&[
        (
            "content/a.md",
            "---\ntitle: Post\ndraft: maybe\nweight: heavy\n---\nA\n",
        ),
        (
            "content/b.md",
            "+++\ntitle = \"Post\"\ndraft = \"maybe\"\nweight = \"heavy\"\n+++\nB\n",
        ),
    ]);
    assert_eq!(
        errors(&tmp),
        sorted([
            on("content/a.md", BAD_DRAFT),
            on("content/a.md", BAD_WEIGHT),
            on("content/b.md", BAD_DRAFT),
            on("content/b.md", BAD_WEIGHT),
        ])
    );
}

#[test]
fn a_missing_title_is_reported_beside_a_bad_field() {
    let tmp = site_of(&[
        ("content/a.md", "---\ndraft: maybe\n---\nA\n"),
        ("content/b.md", "+++\nweight = \"heavy\"\n+++\nB\n"),
    ]);
    assert_eq!(
        errors(&tmp),
        sorted([
            on("content/a.md", BAD_DRAFT),
            on("content/a.md", NO_TITLE),
            on("content/b.md", BAD_WEIGHT),
            on("content/b.md", NO_TITLE),
        ])
    );
}

#[test]
fn every_front_matter_error_in_a_site_is_reported_on_its_file() {
    let tmp = site_of(&[
        (
            "data/team.toml",
            "[alice]\nname = \"Alice\"\n\n[bob]\nname = \"Bob\"\n",
        ),
        (
            "content/a.md",
            "---\ntitle: A\ndraft: maybe\nweight: heavy\na11y:\n  disable: image-alt\n  unknown: true\n---\nA\n",
        ),
        ("content/b.md", "+++\ndraft = \"maybe\"\n+++\nB\n"),
        // A value from the folder defaults is reported on the page it makes bad, beside the page's own.
        ("content/blog/_dir.toml", "weight = \"heavy\"\n"),
        ("content/blog/post.md", "---\ndraft: maybe\n---\nPost\n"),
        // A `generate` file's errors are its own, not its pages'.
        (
            "content/team/member.md",
            "---\ndraft: maybe\ngenerate:\n  from: data.team\n  address: /team/:slug/\n  nope: 1\n---\nMember\n",
        ),
        ("content/ok.md", "---\ntitle: Ok\n---\nFine\n"),
    ]);
    assert_eq!(
        errors(&tmp),
        sorted([
            on("content/a.md", BAD_DISABLE),
            on("content/a.md", UNKNOWN_KEY),
            on("content/a.md", BAD_DRAFT),
            on("content/a.md", BAD_WEIGHT),
            on("content/b.md", BAD_DRAFT),
            on("content/b.md", NO_TITLE),
            on("content/blog/post.md", BAD_DRAFT),
            on("content/blog/post.md", BAD_WEIGHT),
            on("content/blog/post.md", NO_TITLE),
            on(
                "content/team/member.md",
                "`generate`: unknown field `nope`, expected one of `from`, `address`, `slug`, `title`, `date`, `prev_address`"
            ),
            on("content/team/member.md", BAD_DRAFT),
            on("content/team/member.md", NO_TITLE),
        ])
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
        (
            "content/d.md",
            "+++\ntitle = \"D\"\ndraft = \"maybe\"\n+++\nD\n",
        ),
    ]);
    assert_eq!(
        errors(&tmp),
        sorted([
            on("content/a.md", BAD_WEIGHT),
            on("content/b.md", UNKNOWN_KEY),
            on("content/d.md", BAD_DRAFT),
            on(
                "content/c.md",
                "config: `a11y` front matter: invalid type: boolean `true`, expected struct PageA11y"
            ),
        ])
    );
}

#[test]
fn a_broken_dir_toml_hides_its_pages_front_matter_errors() {
    // Without the folder's defaults a page's title, and any field it would supply, can't be judged, so only the
    // broken `_dir.toml` is reported, even for a field the page sets wrong itself.
    let tmp = site_of(&[
        ("content/blog/_dir.toml", "weight = \n"),
        ("content/blog/post.md", "---\ndraft: maybe\n---\nPost\n"),
        ("content/ok.md", "---\ntitle: Ok\n---\nFine\n"),
    ]);
    let errors = errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0].starts_with("content/blog/_dir.toml: config: TOML parse error"),
        "{errors:?}"
    );
}
