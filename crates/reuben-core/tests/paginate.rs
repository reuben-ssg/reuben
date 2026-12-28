//! A page's `paginate` table: where it may appear, what it may hold, that the file's own page still builds as page 1,
//! and the numbered pages it makes after it.

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::error::{Error, ErrorKind, Item};
use reuben_core::site::{
    BuildOptions, BuildReport, Failure, LoadOptions, PageKey, RenderOptions, Site,
};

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

fn shown_key(tmp: &TempDir, key: &PageKey) -> String {
    let path = key.source.strip_prefix(tmp.path()).unwrap_or(&key.source);
    let path = path.to_string_lossy().replace('\\', "/");
    format!("{path}{}", Item::from(&key.instance))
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

#[test]
fn every_error_in_one_paginate_table_is_reported() {
    let tmp = site_of(&[
        ("content/blog/a.md", &fm("", "a")),
        (
            "content/404.md",
            &fm(
                "paginate:\n  from: site.posts\n  size: 0\n  per: 3\n  sort: date\n  address: /x/",
                "x",
            ),
        ),
        (
            "content/list.md",
            &fm("paginate:\n  from: collections.blog\n  per: 3", "x"),
        ),
    ]);
    let errors = paginate_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "content/404.md", "`404.md`");
    assert_has(&errors, "content/404.md", "`data.<key>[.<key>…]`");
    assert_has(
        &errors,
        "content/404.md",
        "`size` must be a whole number of at least 1, not `0`",
    );
    assert_has(&errors, "content/404.md", "unknown field `per`");
    assert_has(&errors, "content/404.md", "unknown field `sort`");
    assert_has(&errors, "content/404.md", "`/x/` has no `:number`");
    assert_has(&errors, "content/list.md", "unknown field `per`");
    assert_has(&errors, "content/list.md", "missing field `size`");
    assert_eq!(errors.len(), 8, "{errors:#?}");
}

#[test]
fn every_error_in_a_toml_paginate_table_is_reported() {
    let tmp = site_of(&[
        ("content/blog/a.md", &fm("", "a")),
        (
            "content/list.md",
            "+++\ntitle = \"T\"\n[paginate]\nfrom = \"collections.blog\"\nsize = 2.5\nper = 3\n+++\nx\n",
        ),
    ]);
    let errors = paginate_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "content/list.md", "`size`");
    assert_has(&errors, "content/list.md", "unknown field `per`");
    assert_eq!(errors.len(), 2, "{errors:#?}");
}

#[test]
fn paginate_table_errors_in_several_files_are_reported_beside_a_generate_error() {
    let tmp = site_of(&[
        ("data/team.toml", "[alice]\nname = \"Alice\"\n"),
        ("content/blog/a.md", &fm("", "a")),
        (
            "content/a.md",
            &fm(
                "paginate:\n  from: collections.blog\n  size: -1\n  per: 3\n  address: /a/:nope/",
                "x",
            ),
        ),
        (
            "content/b.md",
            &fm(
                "address: /b.html\npaginate:\n  from: nope\n  size: 2.5",
                "x",
            ),
        ),
        (
            "content/team/member.md",
            &fm(
                "generate:\n  from: data.team\n  address: /team/:slug/\n  nope: 1\n  title: 3",
                "x",
            ),
        ),
    ]);
    let all = all_errors(&tmp, &build(&tmp).unwrap_err());
    let errors = paginate_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "content/a.md", "not `-1`");
    assert_has(&errors, "content/a.md", "unknown field `per`");
    assert_has(&errors, "content/a.md", "`:nope`");
    assert_has(&errors, "content/b.md", "not `nope`");
    assert_has(&errors, "content/b.md", "not `2.5`");
    assert_has(&errors, "content/b.md", "page 1 is at `/b.html`");
    assert_eq!(errors.len(), 6, "{errors:#?}");
    assert_has(&all, "content/team/member.md", "unknown field `nope`");
    assert_has(&all, "content/team/member.md", "`title`");
    assert_eq!(all.len(), 8, "{all:#?}");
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
    // Every page 1 is as it was, and the numbered pages are the only others.
    let mut paged = outputs(&tmp);
    for (rel, bytes) in outputs(&plain) {
        assert_eq!(paged.remove(&rel), Some(bytes), "{rel}");
    }
    let numbered: Vec<&str> = paged.keys().map(String::as_str).collect();
    assert_eq!(
        numbered,
        [
            "blog/archive/page/2/index.html",
            "blog/page/2/index.html",
            "page/2/index.html",
            "page/3/index.html"
        ]
    );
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

// ----- the numbered pages -----

fn build_with(tmp: &TempDir, drafts: bool) -> Result<BuildReport, Failure> {
    Site::load(tmp.path())?.build(&BuildOptions {
        drafts,
        out: tmp.path().join("dist"),
        jobs: None,
    })
}

fn built_with(tmp: &TempDir, drafts: bool) -> BuildReport {
    build_with(tmp, drafts).unwrap_or_else(|f| panic!("{:#?}", f.errors))
}

fn built(tmp: &TempDir) -> BuildReport {
    built_with(tmp, false)
}

/// The output file at `rel` under `dist/`.
fn read(tmp: &TempDir, rel: &str) -> String {
    let path = dist(tmp).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn written(tmp: &TempDir, rel: &str) -> bool {
    dist(tmp).join(rel).exists()
}

/// `count` posts under `content/blog/`, `post-01.md` onwards, each titled `Post NN`.
fn posts(count: usize) -> Vec<(String, String)> {
    (1..=count)
        .map(|i| {
            (
                format!("content/blog/post-{i:02}.md"),
                format!("---\ntitle: Post {i:02}\n---\npost {i}\n"),
            )
        })
        .collect()
}

/// A site of `files` and `more`.
fn site_with(files: &[(&str, &str)], more: &[(String, String)]) -> TempDir {
    let tmp = site_of(files);
    for (path, text) in more {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

/// A page over `from` with `size` items a page, and `more` as extra lines in the table.
fn list(from: &str, size: u32, more: &str) -> String {
    fm(
        &format!("paginate:\n  from: {from}\n  size: {size}\n{more}"),
        "list",
    )
}

#[test]
fn a_from_that_names_nothing_or_no_list_is_an_error_naming_the_page_and_the_path() {
    let tmp = site_of(&[
        ("data/site.toml", "name = \"S\"\n"),
        ("content/blog/a.md", &fm("", "a")),
        ("content/missing.md", &list("data.nope", 2, "")),
        ("content/deeper.md", &list("data.site.nope", 2, "")),
        ("content/text.md", &list("data.site.name", 2, "")),
        ("content/none.md", &list("collections.nope", 2, "")),
    ]);
    let errors = paginate_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "content/missing.md", "`data.nope`");
    assert_has(&errors, "content/deeper.md", "`data.site.nope`");
    assert_has(&errors, "content/text.md", "`data.site.name` is text");
    assert_has(&errors, "content/none.md", "no collection `nope`");
    assert_has(&errors, "content/none.md", "`blog`");
    assert_eq!(errors.len(), 4, "{errors:#?}");
}

#[test]
fn twenty_five_posts_by_ten_make_three_pages_with_none_at_page_1() {
    let tmp = site_with(
        &[("content/blog/index.md", &list("collections.blog", 10, ""))],
        &posts(25),
    );
    let report = built(&tmp);
    assert!(report.warnings.is_empty(), "{:#?}", report.warnings);
    assert_eq!(report.pages_written, 25 + 3);
    for rel in [
        "blog/index.html",
        "blog/page/2/index.html",
        "blog/page/3/index.html",
    ] {
        assert!(read(&tmp, rel).contains("list"), "{rel}");
    }
    assert!(!written(&tmp, "blog/page/1/index.html"));
    assert!(!written(&tmp, "blog/page/4/index.html"));
}

#[test]
fn the_home_page_and_pages_without_a_trailing_slash_number_in_page_1s_form() {
    let files = |config: &str| {
        site_with(
            &[
                ("reuben.toml", config),
                ("content/index.md", &list("collections.blog", 2, "")),
                ("content/blog/index.md", &list("collections.blog", 2, "")),
            ],
            &posts(3),
        )
    };
    let tmp = files("title = \"S\"\n");
    built(&tmp);
    assert!(written(&tmp, "page/2/index.html"));
    assert!(written(&tmp, "blog/page/2/index.html"));
    assert!(!written(&tmp, "page/3/index.html"));

    let tmp = files("title = \"S\"\ntrailing_slash = false\n");
    let report = built(&tmp);
    assert!(report.warnings.is_empty(), "{:#?}", report.warnings);
    assert!(written(&tmp, "blog.html"));
    assert!(written(&tmp, "blog/page/2.html"));
    assert!(written(&tmp, "index.html"));
    assert!(written(&tmp, "page/2.html"));
    assert_eq!(report.pages_written, 3 + 4);
}

#[test]
fn a_paginate_address_places_pages_2_onwards() {
    let tmp = site_with(
        &[(
            "content/blog/index.md",
            &list(
                "collections.blog",
                1,
                "  address: /archive/:section/:number/\n",
            ),
        )],
        &posts(3),
    );
    built(&tmp);
    assert!(written(&tmp, "blog/index.html"));
    assert!(written(&tmp, "archive/blog/2/index.html"));
    assert!(written(&tmp, "archive/blog/3/index.html"));
    assert!(!written(&tmp, "archive/blog/1/index.html"));
    assert!(!written(&tmp, "blog/page/2/index.html"));
}

#[test]
fn a_paginate_address_that_does_not_expand_is_one_error_on_the_file() {
    let tmp = site_with(
        &[(
            "content/blog/index.md",
            &list(
                "collections.blog",
                1,
                "  address: /archive/:year/:number/\n",
            ),
        )],
        &posts(3),
    );
    // Only `:number` differs between the pages, so every page fails as page 2 does.
    let errors = all_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "content/blog/index.md", "`paginate.address`");
    assert_eq!(errors.len(), 1, "{errors:#?}");
}

#[test]
fn a_data_array_or_map_is_split_into_pages_and_an_empty_one_is_one_page() {
    let tmp = site_of(&[
        (
            "data/items.toml",
            "list = [1, 2, 3, 4, 5]\nempty = []\n[map]\na = 1\nb = 2\nc = 3\n[none]\n",
        ),
        ("content/array.md", &list("data.items.list", 2, "")),
        ("content/map.md", &list("data.items.map", 2, "")),
        ("content/empty.md", &list("data.items.empty", 2, "")),
        ("content/none.md", &list("data.items.none", 2, "")),
    ]);
    let report = built(&tmp);
    assert!(report.warnings.is_empty(), "{:#?}", report.warnings);
    assert!(written(&tmp, "array/page/2/index.html"));
    assert!(written(&tmp, "array/page/3/index.html"));
    assert!(!written(&tmp, "array/page/4/index.html"));
    assert!(written(&tmp, "map/page/2/index.html"));
    assert!(!written(&tmp, "map/page/3/index.html"));
    assert!(written(&tmp, "empty/index.html"));
    assert!(!written(&tmp, "empty/page"));
    assert!(written(&tmp, "none/index.html"));
    assert!(!written(&tmp, "none/page"));
    assert_eq!(report.pages_written, 3 + 2 + 1 + 1);
}

#[test]
fn a_data_script_that_fails_reports_its_own_error_only() {
    let tmp = site_of(&[
        ("data/items.rhai", "throw \"no items today\";"),
        ("content/list.md", &list("data.items", 2, "")),
    ]);
    let errors = all_errors(&tmp, &build(&tmp).unwrap_err());
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(errors[0].starts_with("data/items.rhai"), "{errors:#?}");
    assert!(errors[0].contains("no items today"), "{errors:#?}");
}

#[test]
fn a_draft_member_counts_only_in_a_build_with_drafts() {
    let mut files = posts(4);
    files.push((
        "content/blog/post-05.md".to_string(),
        "---\ntitle: Post 05\ndraft: true\n---\npost 5\n".to_string(),
    ));
    let tmp = site_with(
        &[("content/blog/index.md", &list("collections.blog", 2, ""))],
        &files,
    );
    let report = built(&tmp);
    assert!(written(&tmp, "blog/page/2/index.html"));
    assert!(!written(&tmp, "blog/page/3/index.html"));
    assert_eq!(report.pages_written, 4 + 2);

    std::fs::remove_dir_all(dist(&tmp)).unwrap();
    let report = built_with(&tmp, true);
    assert!(written(&tmp, "blog/page/2/index.html"));
    assert!(written(&tmp, "blog/page/3/index.html"));
    assert_eq!(report.pages_written, 5 + 3);
}

#[test]
fn a_draft_paginated_file_writes_none_of_its_pages_without_drafts() {
    let tmp = site_with(
        &[(
            "content/blog/index.md",
            &fm(
                "draft: true\npaginate:\n  from: collections.blog\n  size: 1",
                "list",
            ),
        )],
        &posts(3),
    );
    built(&tmp);
    assert!(!written(&tmp, "blog/index.html"));
    assert!(!written(&tmp, "blog/page"));
    std::fs::remove_dir_all(dist(&tmp)).unwrap();
    built_with(&tmp, true);
    assert!(written(&tmp, "blog/page/3/index.html"));
}

#[test]
fn a_file_is_not_one_of_its_own_items_but_stays_in_its_collection() {
    // Two posts and the list itself: without the list among its items, two items a page make one page.
    let tmp = site_with(
        &[
            ("content/blog/index.md", &list("collections.blog", 2, "")),
            (
                "content/index.md",
                "---\ntitle: Home\n---\n[{{ collections.blog.pages.len() }}]\n",
            ),
        ],
        &posts(2),
    );
    built(&tmp);
    assert!(!written(&tmp, "blog/page/2/index.html"));
    let home = read(&tmp, "index.html");
    assert!(home.contains("[3]"), "{home}");
}

#[test]
fn pages_2_onwards_join_no_collection_and_every_page_is_counted() {
    let home = "---\ntitle: Home\n---\n\
        [{{ collections.blog.pages.len() }}]\
        [{{ let t = collections.blog.tree; t.title + \"|\" + t.url + \"|\" + t.children.reduce(|s, n| s + n.url + \",\", \"\") }}]\n";
    let site = |table: &str| {
        site_with(
            &[
                ("content/index.md", home),
                (
                    "content/blog/index.md",
                    &format!("---\ntitle: Blog\n{table}---\nlist\n"),
                ),
            ],
            &posts(5),
        )
    };
    let plain = site("");
    let plain_report = built(&plain);
    let tmp = site("paginate:\n  from: collections.blog\n  size: 2\n");
    let report = built(&tmp);
    assert_eq!(read(&tmp, "index.html"), read(&plain, "index.html"));
    assert!(read(&tmp, "index.html").contains("[6]"));
    assert_eq!(report.pages_written, plain_report.pages_written + 2);

    // `reuben check` renders without writing, and counts the same pages.
    let load = LoadOptions {
        envs: Vec::new(),
        lint: true,
    };
    let render = RenderOptions {
        drafts: false,
        jobs: None,
    };
    let (_, rendered) = Site::load_and_render(tmp.path(), &load, &render).unwrap();
    let (_, checked) = rendered.unwrap_or_else(|f| panic!("{:#?}", f.errors));
    assert_eq!(checked.pages_written, report.pages_written);
}

#[test]
fn a_generate_over_a_paginated_collection_makes_no_page_for_the_numbered_pages() {
    let tmp = site_with(
        &[
            ("content/blog/index.md", &list("collections.blog", 2, "")),
            (
                "content/cards/card.md",
                &fm(
                    "generate:\n  from: collections.blog\n  address: /cards/:slug/",
                    "card",
                ),
            ),
        ],
        &posts(5),
    );
    let report = built(&tmp);
    assert!(written(&tmp, "blog/page/3/index.html"));
    // One card per post and one for the list's own page, which is a member of `blog`.
    assert!(written(&tmp, "cards/post-05/index.html"));
    assert!(written(&tmp, "cards/blog/index.html"));
    assert_eq!(report.pages_written, 5 + 3 + 6);
}

#[test]
fn a_member_that_fails_is_reported_alone_and_the_pages_still_render() {
    // The `where` fails on the post without a `rank`, which is reported on it; the list renders without it.
    let ranked = |i: usize| format!("---\ntitle: Post {i}\nrank: 1\n---\npost\n");
    let tmp = site_of(&[
        (
            "reuben.toml",
            "title = \"S\"\n[collections.blog]\nfolders = [\"blog\"]\nwhere = \"page.rank * 2 > 0\"\n",
        ),
        (
            "content/blog/index.md",
            &fm(
                "rank: 1\npaginate:\n  from: collections.blog\n  size: 2",
                "list",
            ),
        ),
        ("content/blog/post-1.md", &ranked(1)),
        ("content/blog/post-2.md", &ranked(2)),
        ("content/blog/post-3.md", &fm("", "unranked")),
        ("content/blog/post-4.md", &ranked(4)),
    ]);
    let failure = build(&tmp).unwrap_err();
    let errors = all_errors(&tmp, &failure);
    assert_has(&errors, "reuben.toml", "`where` of collection `blog`");
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let ErrorKind::Script(e) = &failure.errors[0].kind else {
        panic!("{errors:#?}");
    };
    let on: Vec<String> = e.pages.iter().map(|k| shown_key(&tmp, k)).collect();
    assert_eq!(on, ["content/blog/post-3.md"]);
}

#[test]
fn a_numbered_page_that_collides_with_a_page_is_named_by_number() {
    let tmp = site_with(
        &[
            ("content/blog/index.md", &list("collections.blog", 2, "")),
            ("content/blog/page/2.md", &fm("", "hand-written")),
        ],
        &posts(3),
    );
    let errors = all_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(
        &errors,
        "content/blog/index.md (page 2)",
        "content/blog/page/2.md",
    );
    assert_eq!(errors.len(), 1, "{errors:#?}");
}

// ----- what a paginated page sees -----

/// Every page's `pager` and the titles of its items, as a layout prints them.
const PAGER_LAYOUT: &str = "Page {{ pager.number }} of {{ pager.count }} \
    | prev={{ pager.prev }} | next={{ pager.next }} | first={{ pager.first }} | last={{ pager.last }} \
    | size={{ pager.size }} | total={{ pager.total }} \
    | urls={{ pager.urls.reduce(|s, u| s + u + \" \", \"\") }}\
    | items={{ pager.items.reduce(|s, p| s + p.title + \",\", \"\") }}\n{{ content }}";

/// A page that changes its copy of `pager.urls` changes no other page's.
#[test]
fn a_page_changing_its_urls_changes_only_its_own() {
    let layout = "{{ let u = pager.urls; u.push(`x${pager.number}`); u[0] += \"!\"; u.reduce(|s, v| s + v + \" \", \"\") }}\
        |{{ pager.urls.reduce(|s, v| s + v + \" \", \"\") }}\n{{ content }}";
    let tmp = site_with(
        &[
            ("layouts/list.html", layout),
            (
                "content/blog/index.md",
                &list("collections.blog", 10, "layout: list"),
            ),
        ],
        &posts(15),
    );
    built(&tmp);
    let first = read(&tmp, "blog/index.html");
    assert!(
        first.starts_with("/blog/! /blog/page/2/ x1 |/blog/ /blog/page/2/ \n"),
        "{first}"
    );
    let second = read(&tmp, "blog/page/2/index.html");
    assert!(
        second.starts_with("/blog/! /blog/page/2/ x2 |/blog/ /blog/page/2/ \n"),
        "{second}"
    );
}

/// `pager` is a constant, so adding a key to it, or to an item in it, is an error; a copy takes one.
#[test]
fn adding_a_key_to_the_pager_is_an_error() {
    for (adds, copy) in [
        ("pager.extra = 1", "`let copy = pager; copy.extra = 1;`"),
        (
            "pager.items[0].extra = 1",
            "`let copy = pager.items[0]; copy.extra = 1;`",
        ),
    ] {
        let layout = format!("{{{{ {adds}; \"\" }}}}\n{{{{ content }}}}");
        let tmp = site_with(
            &[
                ("layouts/list.html", &layout),
                (
                    "content/blog/index.md",
                    &list("collections.blog", 10, "layout: list"),
                ),
            ],
            &posts(15),
        );
        let errors = build(&tmp).unwrap_err().errors;
        assert_eq!(errors.len(), 1, "{adds}: {errors:#?}");
        let ErrorKind::Script(e) = &errors[0].kind else {
            panic!("{adds}: {errors:?}")
        };
        assert!(
            e.message.starts_with("Cannot modify constant pager;") && e.message.contains(copy),
            "{adds}: {}",
            e.message
        );
    }
    let layout =
        "{{ let p = pager; p.extra = p.number; p.extra }}|{{ `${pager.extra}` }}\n{{ content }}";
    let tmp = site_with(
        &[
            ("layouts/list.html", layout),
            (
                "content/blog/index.md",
                &list("collections.blog", 10, "layout: list"),
            ),
        ],
        &posts(15),
    );
    built(&tmp);
    assert!(read(&tmp, "blog/index.html").starts_with("1|\n"));
    assert!(read(&tmp, "blog/page/2/index.html").starts_with("2|\n"));
}

#[test]
fn a_layout_numbers_every_page_and_links_its_neighbours() {
    let tmp = site_with(
        &[
            ("layouts/list.html", PAGER_LAYOUT),
            (
                "content/blog/index.md",
                &list("collections.blog", 10, "layout: list"),
            ),
        ],
        &posts(25),
    );
    built(&tmp);
    let titles = |from: usize, to: usize| -> String {
        (from..=to).map(|i| format!("Post {i:02},")).collect()
    };
    let urls = "urls=/blog/ /blog/page/2/ /blog/page/3/ ";
    let expected = [
        (
            "blog/index.html",
            format!(
                "Page 1 of 3 | prev= | next=/blog/page/2/ | first=/blog/ | last=/blog/page/3/ \
                | size=10 | total=25 | {urls}| items={}\n",
                titles(1, 10)
            ),
        ),
        (
            "blog/page/2/index.html",
            format!(
                "Page 2 of 3 | prev=/blog/ | next=/blog/page/3/ | first=/blog/ | last=/blog/page/3/ \
                | size=10 | total=25 | {urls}| items={}\n",
                titles(11, 20)
            ),
        ),
        (
            "blog/page/3/index.html",
            format!(
                "Page 3 of 3 | prev=/blog/page/2/ | next= | first=/blog/ | last=/blog/page/3/ \
                | size=10 | total=25 | {urls}| items={}\n",
                titles(21, 25)
            ),
        ),
    ];
    for (rel, want) in expected {
        let got = read(&tmp, rel);
        assert!(got.starts_with(&want), "{rel}:\n{got}\nwant:\n{want}");
    }
}

/// The titles a page shows after `label=`, split at commas.
fn shown_titles(html: &str, label: &str) -> Vec<String> {
    let start = html.find(&format!("{label}=")).unwrap() + label.len() + 1;
    let rest = &html[start..];
    let end = rest.find(']').unwrap();
    rest[..end]
        .split(',')
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

#[test]
fn a_collections_items_come_in_its_sort_order_as_its_pages_list_them() {
    for (sort, first) in [("title", "Post 01"), ("-title", "Post 07")] {
        let config =
            format!("title = \"S\"\n[collections.blog]\nfolders = [\"blog\"]\nsort = \"{sort}\"\n");
        let body = "[pager={{ pager.items.reduce(|s, p| s + p.title + \",\", \"\") }}]\
            [all={{ collections.blog.pages.filter(|p| p.path != page.path).reduce(|s, p| s + p.title + \",\", \"\") }}]";
        let tmp = site_with(
            &[
                ("reuben.toml", &config),
                (
                    "content/blog/index.md",
                    &format!(
                        "---\ntitle: Blog\npaginate:\n  from: collections.blog\n  size: 3\n---\n{body}\n"
                    ),
                ),
            ],
            &posts(7),
        );
        built(&tmp);
        let pages = [
            "blog/index.html",
            "blog/page/2/index.html",
            "blog/page/3/index.html",
        ];
        let all = shown_titles(&read(&tmp, pages[0]), "all");
        assert_eq!(all.len(), 7, "{sort}: {all:?}");
        assert_eq!(all[0], first, "{sort}: {all:?}");
        for (rel, slice) in pages.iter().zip(all.chunks(3)) {
            assert_eq!(
                shown_titles(&read(&tmp, rel), "pager"),
                slice,
                "{sort}: {rel}"
            );
        }
    }
}

#[test]
fn a_data_maps_items_arrive_sorted_by_key() {
    let tmp = site_of(&[
        (
            "data/items.toml",
            "[map]\nc = \"three\"\na = \"one\"\nb = \"two\"\n",
        ),
        (
            "content/list.md",
            &fm(
                "paginate:\n  from: data.items.map\n  size: 2",
                "[{{ pager.items.reduce(|s, v| s + v + \",\", \"\") }}]",
            ),
        ),
    ]);
    built(&tmp);
    assert!(read(&tmp, "list/index.html").contains("[one,two,]"));
    assert!(read(&tmp, "list/page/2/index.html").contains("[three,]"));
}

#[test]
fn a_draft_member_counts_in_the_pager_only_with_drafts() {
    let mut files = posts(4);
    files.push((
        "content/blog/post-05.md".to_string(),
        "---\ntitle: Post 05\ndraft: true\n---\npost 5\n".to_string(),
    ));
    let body = "[{{ pager.number }}/{{ pager.count }}/{{ pager.total }}/{{ pager.urls.len() }}/{{ pager.last }}]\
        [{{ pager.items.reduce(|s, p| s + p.title + \",\", \"\") }}]";
    let tmp = site_with(
        &[(
            "content/blog/index.md",
            &fm("paginate:\n  from: collections.blog\n  size: 2", body),
        )],
        &files,
    );
    built(&tmp);
    let page2 = read(&tmp, "blog/page/2/index.html");
    assert!(
        page2.contains("[2/2/4/2//blog/page/2/][Post 03,Post 04,]"),
        "{page2}"
    );

    std::fs::remove_dir_all(dist(&tmp)).unwrap();
    built_with(&tmp, true);
    let page2 = read(&tmp, "blog/page/2/index.html");
    assert!(
        page2.contains("[2/3/5/3//blog/page/3/][Post 03,Post 04,]"),
        "{page2}"
    );
    let page3 = read(&tmp, "blog/page/3/index.html");
    assert!(
        page3.contains("[3/3/5/3//blog/page/3/][Post 05,]"),
        "{page3}"
    );
}

#[test]
fn only_page_url_and_pager_differ_between_pages() {
    let mut files = posts(4);
    files.push((
        "content/blog/post-05.md".to_string(),
        "---\ntitle: Post 05\ndraft: true\n---\npost 5\n".to_string(),
    ));
    let body = "[{{ page.title }}|{{ page.draft }}|{{ page.collection }}|{{ page.collections.reduce(|s, n| s + n + \";\", \"\") }}|{{ page.url }}|{{ page.slug }}|{{ page.path }}|{{ page.toc.reduce(|s, e| s + e.text + \";\", \"\") }}]";
    let tmp = site_with(
        &[(
            "content/blog/index.md",
            &fm(
                "paginate:\n  from: collections.blog\n  size: 2",
                &format!("## Intro\n\n{body}"),
            ),
        )],
        &files,
    );
    built(&tmp);
    let one = read(&tmp, "blog/index.html");
    assert!(
        one.contains("[T|false|blog|blog;|/blog/|blog|blog/index.md|Intro;]"),
        "{one}"
    );
    let two = read(&tmp, "blog/page/2/index.html");
    assert!(
        two.contains("[T|false|blog|blog;|/blog/page/2/|blog|blog/index.md|Intro;]"),
        "{two}"
    );

    // Page 3 exists only because of the draft member, and still shows the file's own `draft`.
    std::fs::remove_dir_all(dist(&tmp)).unwrap();
    built_with(&tmp, true);
    let three = read(&tmp, "blog/page/3/index.html");
    assert!(
        three.contains("[T|false|blog|blog;|/blog/page/3/|blog|blog/index.md|Intro;]"),
        "{three}"
    );
}

#[test]
fn a_draft_paginated_files_pages_all_show_its_draft() {
    let tmp = site_with(
        &[(
            "content/blog/index.md",
            &fm(
                "draft: true\npaginate:\n  from: collections.blog\n  size: 2",
                "[draft={{ page.draft }}]",
            ),
        )],
        &posts(3),
    );
    built_with(&tmp, true);
    for rel in ["blog/index.html", "blog/page/2/index.html"] {
        assert!(read(&tmp, rel).contains("[draft=true]"), "{rel}");
    }
}

#[test]
fn sidecar_and_folder_script_functions_read_the_pager() {
    let tmp = site_with(
        &[
            ("content/list/_dir.toml", "scripts = [\"list.rhai\"]\n"),
            (
                "content/list/list.rhai",
                "const COUNT = pager.count;\nfn count() { global::COUNT }\n",
            ),
            (
                "content/list/index.rhai",
                "const NUMBER = pager.number;\nfn number() { global::NUMBER }\nlet firsts = pager.items[0].title;\n",
            ),
            (
                "content/list/index.md",
                &fm(
                    "paginate:\n  from: collections.blog\n  size: 2",
                    "[{{ number() }} of {{ count() }}: {{ firsts }}]",
                ),
            ),
        ],
        &posts(3),
    );
    built(&tmp);
    let one = read(&tmp, "list/index.html");
    assert!(one.contains("[1 of 2: Post 01]"), "{one}");
    let two = read(&tmp, "list/page/2/index.html");
    assert!(two.contains("[2 of 2: Post 03]"), "{two}");
}

#[test]
fn a_page_that_is_not_paginated_has_no_pager() {
    let tmp = site_of(&[("content/plain.md", &fm("", "{{ pager.number }}"))]);
    let errors = all_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "content/plain.md", "Variable not found: pager");
    assert_eq!(errors.len(), 1, "{errors:#?}");
}

/// The site's script errors, each as `<path under the site>: <message> [<pages that ran into it>]`.
fn script_errors(tmp: &TempDir, errors: &[Error]) -> Vec<String> {
    errors
        .iter()
        .filter_map(|e| match &e.kind {
            ErrorKind::Script(script) => {
                let pages: Vec<String> = script.pages.iter().map(|p| shown_key(tmp, p)).collect();
                Some(format!("{} [{}]", shown(tmp, e), pages.join(", ")))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn a_block_or_sidecar_error_every_page_hits_is_one_error_listing_each_page() {
    let each =
        " [content/blog/index.md, content/blog/index.md (page 2), content/blog/index.md (page 3)]";
    let tmp = site_with(
        &[(
            "content/blog/index.md",
            &fm(
                "paginate:\n  from: collections.blog\n  size: 1",
                "{{ pager.nope.to_upper() }}",
            ),
        )],
        &posts(3),
    );
    let failure = build(&tmp).unwrap_err();
    let errors = script_errors(&tmp, &failure.errors);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].starts_with("content/blog/index.md: ") && errors[0].ends_with(each),
        "{errors:#?}"
    );

    let tmp = site_with(
        &[
            ("content/blog/index.md", &list("collections.blog", 1, "")),
            (
                "content/blog/index.rhai",
                "let x = pager.nope.to_upper();\n",
            ),
        ],
        &posts(3),
    );
    let failure = build(&tmp).unwrap_err();
    let errors = script_errors(&tmp, &failure.errors);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].starts_with("content/blog/index.rhai: ") && errors[0].ends_with(each),
        "{errors:#?}"
    );
}

#[test]
fn reads_through_the_pager_never_warn_of_a_missing_field() {
    let tmp = site_with(
        &[(
            "content/blog/index.md",
            &fm(
                "paginate:\n  from: collections.blog\n  size: 2",
                "[{{ pager.items.reduce(|s, p| s + p.title + p.nope, \"\") }}{{ pager.urls.len() }}{{ page.nope }}]",
            ),
        )],
        &posts(3),
    );
    // `reuben check` checks the page's own fields, once for the file, and none read through `pager`.
    let load = LoadOptions {
        lint: true,
        ..Default::default()
    };
    let render = RenderOptions {
        drafts: false,
        jobs: None,
    };
    let site = Site::load_with(tmp.path(), &load).unwrap();
    let (_, report) = site
        .render(&render)
        .unwrap_or_else(|f| panic!("{:#?}", f.errors));
    let missing: Vec<&str> = report
        .findings
        .iter()
        .filter(|f| f.rule == reuben_a11y::Rule::MissingField)
        .map(|f| f.message.as_str())
        .collect();
    assert_eq!(missing, ["no page has a field named `nope`"]);
}

/// A closure passed to a method called on `pager` can read `pager` again, from the page's block and from its layout,
/// as it can `data`, on one thread or several.
#[test]
fn a_closure_inside_a_method_on_pager_reads_pager() {
    let tmp = site_with(
        &[
            ("data/team.toml", "lead = \"Grace\"\n"),
            (
                "content/blog/index.md",
                &fm(
                    "paginate:\n  from: collections.blog\n  size: 2\nlayout: list",
                    "{{ pager.items.map(|p| `${pager.number}:${p.title}:${data.team.lead}`) }}",
                ),
            ),
            (
                "layouts/list.html",
                "[{{ pager.urls.map(|u| pager.number + u) }}]{{ content }}",
            ),
        ],
        &posts(3),
    );
    let mut first = None;
    for jobs in [Some(1), Some(3), None] {
        let report = Site::load(tmp.path()).unwrap().build(&BuildOptions {
            drafts: false,
            out: tmp.path().join("dist"),
            jobs,
        });
        assert!(
            report.is_ok(),
            "{jobs:?}: {:?}",
            report.err().map(|f| f.errors)
        );
        let all = outputs(&tmp);
        assert_eq!(first.get_or_insert_with(|| all.clone()), &all, "{jobs:?}");
        let one = read(&tmp, "blog/index.html");
        assert!(
            one.starts_with("[1/blog/1/blog/page/2/]<p>1:Post 01:Grace1:Post 02:Grace</p>"),
            "{jobs:?}: {one}"
        );
        let two = read(&tmp, "blog/page/2/index.html");
        assert!(
            two.starts_with("[2/blog/2/blog/page/2/]<p>2:Post 03:Grace</p>"),
            "{jobs:?}: {two}"
        );
    }
}
