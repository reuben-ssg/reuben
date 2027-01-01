//! `generate` and `paginate` on one file: `paginate.from: item.<key>` names a list in each item, and the load checks
//! where it may be set and what the pair may hold.

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::error::{Error, Item};
use reuben_core::site::{BuildOptions, BuildReport, Failure, Site};

fn site_of(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

fn build(tmp: &TempDir) -> Result<BuildReport, Failure> {
    Site::load(tmp.path())?.build(&BuildOptions {
        drafts: false,
        out: tmp.path().join("dist"),
        jobs: None,
    })
}

/// Every error of a build that fails, each as `<path under the site>[ (item "<slug>")]: <message>`, sorted.
fn errors(tmp: &TempDir) -> Vec<String> {
    let failure = build(tmp).expect_err("the build should fail");
    let mut out: Vec<String> = failure.errors.iter().map(|e| shown(tmp, e)).collect();
    out.sort();
    out
}

fn shown(tmp: &TempDir, e: &Error) -> String {
    let path = e.path.strip_prefix(tmp.path()).unwrap_or(&e.path);
    let path = path.to_string_lossy().replace('\\', "/");
    format!("{path}{}: {}", Item::from(&e.instance), e.kind)
}

/// A Markdown page titled `T` with `front` as extra front matter lines.
fn fm(front: &str) -> String {
    format!("---\ntitle: T\n{front}\n---\nbody\n")
}

/// A file pairing `generate` over `from` at `address` with `paginate` over `paginate_from`, with `more` as extra lines
/// in the `paginate` table.
fn paired(from: &str, address: &str, paginate_from: &str, more: &str) -> String {
    fm(&format!(
        "generate:\n  from: {from}\n  address: {address}\npaginate:\n  from: {paginate_from}\n  size: 2\n{more}"
    ))
}

/// The refusal a valid pairing still gets.
const REFUSED: &str = "`paginate` and `generate` can't both be set: a `generate` file has no page of its own to split";

/// Authors with books, and two tagged posts carrying `go` and `rust`.
fn base() -> Vec<(&'static str, String)> {
    vec![
        ("reuben.toml", "title = \"T\"\n[taxonomies.tags]\n".into()),
        (
            "data/authors.toml",
            "[ann]\nname = \"Ann\"\nbooks = [\"A1\", \"A2\", \"A3\"]\nlinks = { books = [\"L1\"] }\n".into(),
        ),
        (
            "content/blog/p1.md",
            "---\ntitle: P1\ntags: [Rust, Go]\n---\none\n".into(),
        ),
        (
            "content/blog/p2.md",
            "---\ntitle: P2\ntags: [Rust]\n---\ntwo\n".into(),
        ),
    ]
}

fn site_with(extra: &[(&str, String)]) -> TempDir {
    let mut files = base();
    files.extend(extra.iter().map(|(p, t)| (*p, t.clone())));
    let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    site_of(&files)
}

#[test]
fn every_pairing_error_is_reported_in_one_run_beside_another_pages_error() {
    let tmp = site_with(&[
        (
            "content/a.md",
            fm("paginate:\n  from: item.links.books\n  size: 2"),
        ),
        (
            "content/b.md",
            fm("generate:\n  from: item.links.books\n  address: /b/:slug/"),
        ),
        (
            "content/c.md",
            paired("data.authors", "/c/:slug/", "data.list", ""),
        ),
        (
            "content/d.md",
            paired("data.authors", "/d/:slug/", "taxonomies.tags", ""),
        ),
        (
            "content/e.md",
            paired("collections.blog", "/e/:slug/", "item.pages", ""),
        ),
        (
            "content/tags/term.md",
            paired("taxonomies.tags", "/tags/:slug/", "item.count", ""),
        ),
        (
            "content/g.md",
            paired(
                "data.authors",
                "/g/:slug/",
                "item.books",
                "  address: /x/page/:number/",
            ),
        ),
        (
            "content/h.md",
            paired(
                "data.authors",
                "/h/:slug/",
                "item.books",
                "  address: /tags/:slug/more/",
            ),
        ),
        (
            "content/i.md",
            paired("data.authors", "/tags/:slug.html", "item.books", ""),
        ),
        ("content/untitled.md", "---\nx: 1\n---\nbody\n".into()),
    ]);
    assert_eq!(
        errors(&tmp),
        [
            "content/a.md: `paginate.from` `item.links.books` names a list in each item of `generate.from`, so it needs `generate` on the same file",
            "content/b.md: `generate.from` can't be `item.links.books`: `item.<key>` names a list in each item, for a `paginate` table beside `generate`",
            "content/c.md: beside `generate`, `paginate.from` must be `item.<key>`, a list in each item; `data.list` would split the same list on every item's page",
            "content/d.md: beside `generate`, `paginate.from` must be `item.<key>`, a list in each item; `taxonomies.tags` would split the same list on every item's page",
            "content/e.md: `paginate` can't be set beside `generate.from` `collections.blog`: a member's lists are its front matter, read only as it renders; pair it with a `data.` or `taxonomies.` source",
            "content/g.md: `paginate.address` `/x/page/:number/` has none of `:slug`, `:title`, `:year`, `:month` or `:day`, so every item's numbered pages would share it",
            "content/h.md: `paginate.address` `/tags/:slug/more/` has no `:number`, so every numbered page would share it",
            "content/i.md: each item's page is at `generate.address` `/tags/:slug.html`, which ends in `.html` and can't be followed by pages 2 onwards, so set `paginate.address` for them",
            "content/tags/term.md: `paginate.from` `item.count` fails on the terms \"go\" and \"rust\": a term's one list is `pages`, so use `item.pages`",
            "content/untitled.md: front matter: `title` is required",
        ]
    );
}

#[test]
fn a_paired_file_reports_each_of_its_problems() {
    let tmp = site_with(&[(
        "content/c.md",
        paired(
            "data.authors",
            "/c/:nope/",
            "data.list",
            "  address: /c/page/:number/",
        ),
    )]);
    assert_eq!(
        errors(&tmp),
        [
            "content/c.md: `generate.address`: address `/c/:nope/` has an unknown token `:nope`",
            "content/c.md: `paginate.address` `/c/page/:number/` has none of `:slug`, `:title`, `:year`, `:month` or `:day`, so every item's numbered pages would share it",
            "content/c.md: beside `generate`, `paginate.from` must be `item.<key>`, a list in each item; `data.list` would split the same list on every item's page",
        ]
    );
}

#[test]
fn a_paired_address_missing_both_its_number_and_an_item_token_is_two_errors() {
    let tmp = site_with(&[(
        "content/c.md",
        paired(
            "data.authors",
            "/c/:slug/",
            "item.books",
            "  address: /c/more/",
        ),
    )]);
    assert_eq!(
        errors(&tmp),
        [
            "content/c.md: `paginate.address` `/c/more/` has no `:number`, so every numbered page would share it",
            "content/c.md: `paginate.address` `/c/more/` has none of `:slug`, `:title`, `:year`, `:month` or `:day`, so every item's numbered pages would share it",
        ]
    );
}

#[test]
fn a_collection_source_is_reported_from_a_generate_table_that_does_not_type() {
    let tmp = site_with(&[(
        "content/e.md",
        fm(
            "generate:\n  from: collections.blog\n  address: /e/:slug/\n  nope: 1\npaginate:\n  from: item.pages\n  size: 2",
        ),
    )]);
    let errors = errors(&tmp);
    assert_eq!(errors.len(), 2, "{errors:#?}");
    assert!(
        errors.contains(&"content/e.md: `paginate` can't be set beside `generate.from` `collections.blog`: a member's lists are its front matter, read only as it renders; pair it with a `data.` or `taxonomies.` source".to_string()),
        "{errors:#?}"
    );
    assert!(
        errors[0].contains("unknown field `nope`") || errors[1].contains("unknown field `nope`"),
        "{errors:#?}"
    );
}

#[test]
fn an_html_page_one_is_fine_beside_a_paginate_address_of_its_own() {
    let tmp = site_with(&[(
        "content/i.md",
        paired(
            "data.authors",
            "/i/:slug.html",
            "item.books",
            "  address: /i/:slug/page/:number/",
        ),
    )]);
    assert_eq!(errors(&tmp), [format!("content/i.md: {REFUSED}")]);
}

#[test]
fn a_valid_pairing_gets_only_the_refusal() {
    for (from, address, item) in [
        ("taxonomies.tags", "/tags/:slug/", "item.pages"),
        ("data.authors", "/authors/:slug/", "item.books"),
        ("data.authors", "/authors/:slug/", "item.links.books"),
    ] {
        let tmp = site_with(&[("content/x/list.md", paired(from, address, item, ""))]);
        assert_eq!(
            errors(&tmp),
            [format!("content/x/list.md: {REFUSED}")],
            "{from} with {item}"
        );
    }
}

#[test]
fn a_term_field_other_than_pages_names_every_term_it_fails_on() {
    let term = |from: &str| {
        (
            "content/tags/term.md",
            paired("taxonomies.tags", "/tags/:slug/", from, ""),
        )
    };
    // A term only a draft carries is listed too, in a build without drafts as in one with them.
    let tmp = site_with(&[
        term("item.pages.first"),
        (
            "content/blog/p3.md",
            "---\ntitle: P3\ndraft: true\ntags: [Zig]\n---\nthree\n".into(),
        ),
    ]);
    assert_eq!(
        errors(&tmp),
        [
            "content/tags/term.md: `paginate.from` `item.pages.first` fails on the terms \"go\", \"rust\" and \"zig\": a term's one list is `pages`, so use `item.pages`"
        ]
    );
    let tmp = site_of(&[
        ("reuben.toml", "title = \"T\"\n[taxonomies.tags]\n"),
        (
            "content/blog/p1.md",
            "---\ntitle: P1\ntags: [Rust]\n---\none\n",
        ),
        (
            "content/tags/term.md",
            &paired("taxonomies.tags", "/tags/:slug/", "item.count", ""),
        ),
    ]);
    assert_eq!(
        errors(&tmp),
        [
            "content/tags/term.md: `paginate.from` `item.count` fails on the term \"rust\": a term's one list is `pages`, so use `item.pages`"
        ]
    );
    // With no terms there are none to name, and the field is still wrong.
    let tmp = site_of(&[
        ("reuben.toml", "title = \"T\"\n[taxonomies.tags]\n"),
        ("content/blog/p1.md", "---\ntitle: P1\n---\none\n"),
        (
            "content/tags/term.md",
            &paired("taxonomies.tags", "/tags/:slug/", "item.count", ""),
        ),
    ]);
    assert_eq!(
        errors(&tmp),
        [
            "content/tags/term.md: `paginate.from` `item.count`: a term's one list is `pages`, so use `item.pages`"
        ]
    );
}

#[test]
fn a_term_field_error_is_reported_beside_the_files_other_errors() {
    let tmp = site_with(&[(
        "content/tags/term.md",
        fm(
            "generate:\n  from: taxonomies.tags\n  address: /tags/:slug/\n  slug: name\npaginate:\n  from: item.count\n  size: 0",
        ),
    )]);
    assert_eq!(
        errors(&tmp),
        [
            "content/tags/term.md: `generate.slug` can't be set over `taxonomies.tags`: each term's page has the term's slug, by which the term finds its page",
            "content/tags/term.md: `paginate.from` `item.count` fails on the terms \"go\" and \"rust\": a term's one list is `pages`, so use `item.pages`",
            "content/tags/term.md: `paginate`: `size` must be a whole number of at least 1, not `0`",
        ]
    );
}

#[test]
fn a_term_field_over_an_undeclared_taxonomy_names_both_problems() {
    let tmp = site_of(&[
        ("content/blog/p1.md", "---\ntitle: P1\n---\none\n"),
        (
            "content/tags/term.md",
            &paired("taxonomies.tags", "/tags/:slug/", "item.count", ""),
        ),
    ]);
    assert_eq!(
        errors(&tmp),
        [
            "content/tags/term.md: `from`: there is no taxonomy `tags`; this site declares none",
            "content/tags/term.md: `paginate.from` `item.count`: a term's one list is `pages`, so use `item.pages`",
        ]
    );
}

#[test]
fn an_item_path_of_one_key_is_refused_outside_a_pair_beside_the_tables_other_errors() {
    let tmp = site_with(&[
        (
            "content/a.md",
            fm("paginate:\n  from: item.pages\n  size: 0"),
        ),
        (
            "content/b.md",
            fm("generate:\n  from: item.books\n  address: /b/:slug/\n  nope: 1"),
        ),
        (
            "content/c.md",
            fm(
                "generate:\n  from: data.authors\n  address: /c/:slug/\npaginate:\n  from: data.list\n  size: 0",
            ),
        ),
        // A pair over `item.` can't be made, so it isn't refused as one.
        (
            "content/d.md",
            paired("item.books", "/d/:slug/", "item.pages", ""),
        ),
    ]);
    assert_eq!(
        errors(&tmp),
        [
            "content/a.md: `paginate.from` `item.pages` names a list in each item of `generate.from`, so it needs `generate` on the same file",
            "content/a.md: `paginate`: `size` must be a whole number of at least 1, not `0`",
            "content/b.md: `generate.from` can't be `item.books`: `item.<key>` names a list in each item, for a `paginate` table beside `generate`",
            "content/b.md: `generate`: unknown field `nope`, expected one of `from`, `address`, `slug`, `title`, `date`, `prev_address`",
            "content/c.md: `paginate`: `size` must be a whole number of at least 1, not `0`",
            "content/c.md: beside `generate`, `paginate.from` must be `item.<key>`, a list in each item; `data.list` would split the same list on every item's page",
            "content/d.md: `generate.from` can't be `item.books`: `item.<key>` names a list in each item, for a `paginate` table beside `generate`",
        ]
    );
}

#[test]
fn a_paginate_address_that_does_not_type_still_counts_as_set() {
    let tmp = site_with(&[(
        "content/i.md",
        paired(
            "data.authors",
            "/i/:slug.html",
            "item.books",
            "  address: 5",
        ),
    )]);
    assert_eq!(
        errors(&tmp),
        [
            format!("content/i.md: {REFUSED}"),
            "content/i.md: `paginate`: invalid type: integer `5`, expected a string".to_string(),
        ]
    );
}
