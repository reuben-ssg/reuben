//! A page's `paginate` table: where it may appear, what it may hold, and that the file's own page still builds as page 1.

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::error::{Error, ErrorKind, Item};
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

fn dist(tmp: &TempDir) -> std::path::PathBuf {
    tmp.path().join("dist")
}

/// A Markdown page with `front` as extra front matter lines.
fn fm(front: &str, body: &str) -> String {
    format!("---\ntitle: T\n{front}\n---\n{body}\n")
}

/// A page with a `paginate` table over `collections.blog`, with `more` as extra lines in the table.
fn paged(more: &str) -> String {
    fm(
        &format!("paginate:\n  from: collections.blog\n  size: 2\n{more}"),
        "list",
    )
}

/// The `paginate` errors, each as `<path under the site>: <message>`.
fn paginate_errors(tmp: &TempDir, errors: &[Error]) -> Vec<String> {
    let mut out: Vec<String> = errors
        .iter()
        .filter(|e| matches!(e.kind, ErrorKind::Paginate(_)))
        .map(|e| shown(tmp, e))
        .collect();
    out.sort();
    out
}

/// Every error, each as `<path under the site>: <message>`.
fn all_errors(tmp: &TempDir, errors: &[Error]) -> Vec<String> {
    let mut out: Vec<String> = errors.iter().map(|e| shown(tmp, e)).collect();
    out.sort();
    out
}

fn shown(tmp: &TempDir, e: &Error) -> String {
    let path = e.path.strip_prefix(tmp.path()).unwrap_or(&e.path);
    let path = path.to_string_lossy().replace('\\', "/");
    format!("{path}{}: {}", Item::from(&e.instance), e.kind)
}

#[track_caller]
fn assert_has(errors: &[String], path: &str, words: &str) {
    assert!(
        errors
            .iter()
            .any(|e| e.starts_with(&format!("{path}: ")) && e.contains(words)),
        "no error on {path} containing {words:?} in {errors:#?}"
    );
}

// ----- where `paginate` may appear -----

#[test]
fn a_dir_toml_cannot_set_paginate() {
    let tmp = site_of(&[
        (
            "content/blog/_dir.toml",
            "[paginate]\nfrom = \"collections.blog\"\nsize = 2\n",
        ),
        ("content/blog/a.md", &fm("", "a")),
    ]);
    let errors = paginate_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "content/blog/_dir.toml", "`paginate`");
    assert_eq!(errors.len(), 1, "{errors:#?}");
}

#[test]
fn paginate_is_an_error_on_templates_and_404() {
    let tmp = site_of(&[
        ("content/blog/a.md", &fm("", "a")),
        ("content/404.md", &paged("")),
        ("content/feed.xml", &paged("")),
        ("content/blog/list.html", &paged("")),
        ("static/card.html", &paged("")),
    ]);
    let errors = paginate_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "content/404.md", "`404.md`");
    for path in [
        "content/feed.xml",
        "content/blog/list.html",
        "static/card.html",
    ] {
        assert_has(&errors, path, "Markdown pages only");
    }
    assert_eq!(errors.len(), 4, "{errors:#?}");
}

#[test]
fn generate_and_paginate_on_one_file_is_an_error() {
    let tmp = site_of(&[
        ("data/team.toml", "[alice]\nname = \"Alice\"\n"),
        ("content/blog/a.md", &fm("", "a")),
        (
            "content/team/member.md",
            &fm(
                "generate:\n  from: data.team\n  address: /team/:slug/\npaginate:\n  from: collections.blog\n  size: 2",
                "member",
            ),
        ),
    ]);
    let errors = paginate_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "content/team/member.md", "`generate`");
    assert_eq!(errors.len(), 1, "{errors:#?}");
}

// ----- what a `paginate` table may hold -----

#[test]
fn paginate_address_must_parse_hold_number_and_not_use_categories() {
    let tmp = site_of(&[
        ("content/blog/a.md", &fm("", "a")),
        ("content/relative.md", &paged("  address: list/:number/\n")),
        (
            "content/unknown.md",
            &paged("  address: /list/:nope/:number/\n"),
        ),
        ("content/fixed.md", &paged("  address: /list/:slug/\n")),
        (
            "content/categories.md",
            &paged("  address: /:categories/:number/\n"),
        ),
        (
            "content/good.md",
            &paged("  address: /:section/:slug/:filename/:number/\n"),
        ),
    ]);
    let errors = paginate_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "content/relative.md", "must start with `/`");
    assert_has(&errors, "content/unknown.md", "`:nope`");
    assert_has(&errors, "content/fixed.md", "`:number`");
    assert_has(&errors, "content/categories.md", "`:categories`");
    assert_eq!(errors.len(), 4, "{errors:#?}");
}

#[test]
fn an_html_page_one_needs_a_paginate_address() {
    let tmp = site_of(&[
        ("content/blog/a.md", &fm("", "a")),
        (
            "content/list.md",
            &fm(
                "address: /list.html\npaginate:\n  from: collections.blog\n  size: 2",
                "x",
            ),
        ),
        (
            "content/named.md",
            &fm(
                "address: /named.html\npaginate:\n  from: collections.blog\n  size: 2\n  address: /named-:number.html",
                "x",
            ),
        ),
    ]);
    let errors = paginate_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "content/list.md", "`paginate.address`");
    assert_has(&errors, "content/list.md", "`/list.html`");
    assert_eq!(errors.len(), 1, "{errors:#?}");
}

#[test]
fn a_paginate_table_must_have_the_known_keys_a_known_source_and_a_size_of_at_least_1() {
    let size = |s: &str| {
        fm(
            &format!("paginate:\n  from: collections.blog\n  size: {s}"),
            "x",
        )
    };
    let tmp = site_of(&[
        ("content/blog/a.md", &fm("", "a")),
        ("content/zero.md", &size("0")),
        ("content/negative.md", &size("-1")),
        ("content/fraction.md", &size("2.5")),
        ("content/text.md", &size("\"3\"")),
        (
            "content/no-size.md",
            &fm("paginate:\n  from: collections.blog", "x"),
        ),
        ("content/no-from.md", &fm("paginate:\n  size: 2", "x")),
        (
            "content/expression.md",
            &fm(
                "paginate:\n  from: collections.blog.filter(|p| p.draft)\n  size: 2",
                "x",
            ),
        ),
        (
            "content/other.md",
            &fm("paginate:\n  from: site.posts\n  size: 2", "x"),
        ),
        ("content/extra.md", &paged("  sort: date\n")),
    ]);
    let errors = paginate_errors(&tmp, &build(&tmp).unwrap_err());
    for path in [
        "content/zero.md",
        "content/negative.md",
        "content/fraction.md",
        "content/text.md",
    ] {
        assert_has(&errors, path, "`size` must be a whole number of at least 1");
    }
    assert_has(&errors, "content/no-size.md", "`size`");
    assert_has(&errors, "content/no-from.md", "`from`");
    for path in ["content/expression.md", "content/other.md"] {
        assert_has(&errors, path, "`data.<key>[.<key>…]`");
        assert_has(&errors, path, "`collections.<name>`");
    }
    assert_has(&errors, "content/extra.md", "`sort`");
    assert_eq!(errors.len(), 9, "{errors:#?}");
}

#[test]
fn a_0_7_paginate_field_is_now_an_error_naming_it() {
    let tmp = site_of(&[("content/a.md", &fm("paginate: true", "a"))]);
    let errors = paginate_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "content/a.md", "`paginate`");
    assert_eq!(errors.len(), 1, "{errors:#?}");
}

#[test]
fn number_is_an_error_outside_paginate_address() {
    let tmp = site_of(&[
        ("data/team.toml", "[alice]\nname = \"Alice\"\n"),
        (
            "content/blog/_dir.toml",
            "address = \"/blog/:number/:slug/\"\n",
        ),
        ("content/blog/a.md", &fm("", "a")),
        ("content/address.md", &fm("address: /a/:number/", "x")),
        ("content/prev.md", &fm("prev_address: /p/:number/", "x")),
        ("content/aliases.md", &fm("aliases: [/al/:number/]", "x")),
        (
            "content/team/member.md",
            &fm(
                "generate:\n  from: data.team\n  address: /team/:slug/:number/",
                "x",
            ),
        ),
    ]);
    let errors = all_errors(&tmp, &build(&tmp).unwrap_err());
    for path in [
        "content/blog/_dir.toml",
        "content/address.md",
        "content/prev.md",
        "content/aliases.md",
        "content/team/member.md",
    ] {
        assert_has(&errors, path, "only `paginate.address`");
    }
    assert_eq!(errors.len(), 5, "{errors:#?}");
}

// ----- every error at once -----

#[test]
fn a_paginate_error_is_reported_beside_a_front_matter_error() {
    let tmp = site_of(&[(
        "content/list.md",
        "---\npaginate:\n  from: collections.blog\n  size: 0\n---\nlist\n",
    )]);
    let errors = all_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "content/list.md", "front matter: ");
    assert_has(&errors, "content/list.md", "`size`");
    assert_eq!(errors.len(), 2, "{errors:#?}");
}

#[test]
fn every_paginate_error_in_a_site_is_reported_in_one_run() {
    let tmp = site_of(&[
        ("data/team.toml", "[alice]\nname = \"Alice\"\n"),
        (
            "content/people/_dir.toml",
            "[paginate]\nfrom = \"collections.blog\"\nsize = 2\n",
        ),
        ("content/people/a.md", &fm("", "a")),
        ("content/blog/a.md", &fm("", "a")),
        ("content/404.md", &paged("")),
        ("content/feed.xml", &paged("")),
        ("static/card.html", &paged("")),
        (
            "content/team/both.md",
            &fm(
                "generate:\n  from: data.team\n  address: /team/:slug/\npaginate:\n  from: collections.blog\n  size: 2",
                "x",
            ),
        ),
        ("content/unparsed.md", &paged("  address: /u/:nope/\n")),
        ("content/fixed.md", &paged("  address: /fixed/\n")),
        (
            "content/categories.md",
            &paged("  address: /:categories/:number/\n"),
        ),
        (
            "content/html.md",
            &fm(
                "address: /h.html\npaginate:\n  from: collections.blog\n  size: 2",
                "x",
            ),
        ),
        (
            "content/zero.md",
            &fm("paginate:\n  from: collections.blog\n  size: 0", "x"),
        ),
        ("content/source.md", &fm("paginate: true", "x")),
        (
            "content/untitled.md",
            "---\npaginate:\n  from: collections.blog\n  size: 2\n  address: /x/\n---\nx\n",
        ),
    ]);
    let all = all_errors(&tmp, &build(&tmp).unwrap_err());
    let errors = paginate_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "content/people/_dir.toml", "`_dir.toml`");
    assert_has(&errors, "content/404.md", "`404.md`");
    assert_has(&errors, "content/feed.xml", "Markdown pages only");
    assert_has(&errors, "static/card.html", "Markdown pages only");
    assert_has(&errors, "content/team/both.md", "`generate`");
    assert_has(&errors, "content/unparsed.md", "`:nope`");
    assert_has(&errors, "content/fixed.md", "`:number`");
    assert_has(&errors, "content/categories.md", "`:categories`");
    assert_has(&errors, "content/html.md", "`paginate.address`");
    assert_has(&errors, "content/zero.md", "`size`");
    assert_has(&errors, "content/source.md", "`paginate`");
    assert_has(&errors, "content/untitled.md", "`:number`");
    assert_has(&all, "content/untitled.md", "front matter: ");
    assert_eq!(errors.len(), 12, "{errors:#?}");
    assert_eq!(all.len(), 13, "{all:#?}");
}

// ----- page 1 builds as before -----

/// Every file under `dist/`, by its path there, with its bytes.
fn outputs(tmp: &TempDir) -> std::collections::BTreeMap<String, Vec<u8>> {
    fn walk(
        dir: &std::path::Path,
        root: &std::path::Path,
        out: &mut std::collections::BTreeMap<String, Vec<u8>>,
    ) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, root, out);
            } else {
                let rel = path.strip_prefix(root).unwrap();
                out.insert(
                    rel.to_string_lossy().replace('\\', "/"),
                    std::fs::read(&path).unwrap(),
                );
            }
        }
    }
    let mut out = Default::default();
    walk(&dist(tmp), &dist(tmp), &mut out);
    out
}

#[test]
fn a_paginated_file_builds_its_own_page_at_its_usual_address_in_its_collection() {
    let site = |table: &str| {
        let page = |title: &str, body: &str| format!("---\ntitle: {title}\n{table}---\n{body}\n");
        let home = page(
            "Home",
            "{{ let s = \"\"; for p in collections.blog.pages { s += \"[\" + p.title + \"]\"; } s }}",
        );
        let index = page("Blog", "blog");
        let archive = page("Archive", "archive");
        site_of(&[
            ("content/index.md", &home),
            ("content/blog/index.md", &index),
            ("content/blog/archive.md", &archive),
            ("content/blog/post.md", "---\ntitle: Post\n---\npost\n"),
        ])
    };
    let plain = site("");
    build(&plain).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    let tmp = site("paginate:\n  from: collections.blog\n  size: 1\n");
    let report = build(&tmp).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    assert!(report.warnings.is_empty(), "{:#?}", report.warnings);
    let home = std::fs::read_to_string(dist(&tmp).join("index.html")).unwrap();
    assert!(home.contains("[Archive]"), "{home}");
    assert!(dist(&tmp).join("blog/archive/index.html").exists());
    assert_eq!(outputs(&tmp), outputs(&plain));
}

#[test]
fn a_paginate_address_is_checked_even_when_the_table_fails_to_type() {
    let tmp = site_of(&[
        ("content/blog/a.md", &fm("", "a")),
        (
            "content/list.md",
            &fm(
                "paginate:\n  from: collections.blog\n  size: 0\n  address: /x/",
                "x",
            ),
        ),
    ]);
    let errors = paginate_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "content/list.md", "`size`");
    assert_has(&errors, "content/list.md", "`/x/` has no `:number`");
    assert_eq!(errors.len(), 2, "{errors:#?}");
}

#[test]
fn an_html_page_one_from_a_dir_toml_address_needs_a_paginate_address() {
    let tmp = site_of(&[
        ("content/blog/_dir.toml", "address = \"/x/:slug.html\"\n"),
        ("content/blog/a.md", &fm("", "a")),
        ("content/blog/list.md", &paged("")),
    ]);
    let errors = paginate_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "content/blog/list.md", "`/x/list.html`");
    assert_eq!(errors.len(), 1, "{errors:#?}");
}

#[test]
fn a_page_one_without_a_trailing_slash_needs_no_paginate_address() {
    let tmp = site_of(&[
        ("reuben.toml", "title = \"S\"\ntrailing_slash = false\n"),
        ("content/blog/a.md", &fm("", "a")),
        ("content/blog/list.md", &paged("")),
    ]);
    let report = build(&tmp).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    assert!(report.warnings.is_empty(), "{:#?}", report.warnings);
    assert!(dist(&tmp).join("blog/list.html").exists());
}
